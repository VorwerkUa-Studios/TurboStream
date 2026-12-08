use crate::PacketHeader;
use anyhow::{anyhow, Result};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

/// Packet overhead added by AEAD sealing: 8-byte counter + 16-byte Poly1305 tag.
pub const SEAL_OVERHEAD: usize = 8 + 16;
pub const MIN_SEALED_PACKET_SIZE: usize = PacketHeader::SIZE + SEAL_OVERHEAD;

pub fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::getrandom(&mut buf).map_err(|e| anyhow!("RNG failure: {}", e))?;
    Ok(buf)
}

pub fn generate_secret_token() -> Result<String> {
    let bytes = random_bytes::<16>()?;
    let mut out = String::with_capacity(35);
    out.push_str("ts_");
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    Ok(out)
}

pub fn compute_hmac(key: &[u8], parts: &[&[u8]]) -> Result<[u8; 32]> {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key)
        .map_err(|e| anyhow!("HMAC key error: {}", e))?;
    for part in parts {
        mac.update(part);
    }
    let result = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&result);
    Ok(out)
}

pub fn verify_hmac(key: &[u8], parts: &[&[u8]], expected: &[u8; 32]) -> Result<bool> {
    let actual = compute_hmac(key, parts)?;
    Ok(bool::from(actual.ct_eq(expected)))
}

/// Derive distinct directional session keys from the pre-shared secret and both nonces.
/// Returns (host_to_client_key, client_to_host_key).
pub fn derive_session_keys(
    psk: &[u8],
    client_nonce: &[u8; 32],
    host_nonce: &[u8; 32],
) -> ([u8; 32], [u8; 32]) {
    let mut h1 = Sha256::new();
    h1.update(b"turbostream-h2c-v2");
    h1.update(psk);
    h1.update(client_nonce);
    h1.update(host_nonce);
    let h2c: [u8; 32] = h1.finalize().into();

    let mut h2 = Sha256::new();
    h2.update(b"turbostream-c2h-v2");
    h2.update(psk);
    h2.update(client_nonce);
    h2.update(host_nonce);
    let c2h: [u8; 32] = h2.finalize().into();

    (h2c, c2h)
}

pub fn encrypt_blob(key: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>> {
    let nonce_bytes = random_bytes::<12>()?;
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext)
        .map_err(|_| anyhow!("Blob encryption failed"))?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(out)
}

pub fn decrypt_blob(key: &[u8; 32], blob: &[u8]) -> Result<Vec<u8>> {
    if blob.len() < 12 + 16 {
        return Err(anyhow!("Encrypted blob too small"));
    }
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    cipher
        .decrypt(Nonce::from_slice(&blob[..12]), &blob[12..])
        .map_err(|_| anyhow!("Blob decryption failed"))
}

/// 1024-packet sliding-window anti-replay filter.
struct ReplayWindow {
    highest: u64,
    initialized: bool,
    bitmap: [u64; 16], // 16 * 64 = 1024 packets window
}

impl ReplayWindow {
    const WINDOW_SIZE: u64 = 1024;

    fn new() -> Self {
        Self {
            highest: 0,
            initialized: false,
            bitmap: [0u64; 16],
        }
    }

    fn check_and_mark(&mut self, seq: u64) -> bool {
        if !self.initialized {
            self.initialized = true;
            self.highest = seq;
            self.bitmap[0] = 1;
            return true;
        }

        if seq > self.highest {
            let shift = seq - self.highest;
            if shift >= Self::WINDOW_SIZE {
                self.bitmap = [0u64; 16];
            } else {
                let word_shift = (shift / 64) as usize;
                let bit_shift = (shift % 64) as u32;
                if word_shift > 0 {
                    for i in (word_shift..16).rev() {
                        self.bitmap[i] = self.bitmap[i - word_shift];
                    }
                    for i in 0..word_shift {
                        self.bitmap[i] = 0;
                    }
                }
                if bit_shift > 0 {
                    for i in (1..16).rev() {
                        self.bitmap[i] =
                            (self.bitmap[i] << bit_shift) | (self.bitmap[i - 1] >> (64 - bit_shift));
                    }
                    self.bitmap[0] <<= bit_shift;
                }
            }
            self.highest = seq;
            self.bitmap[0] |= 1;
            true
        } else {
            let diff = self.highest - seq;
            if diff >= Self::WINDOW_SIZE {
                return false;
            }
            let word = (diff / 64) as usize;
            let bit = (diff % 64) as u32;
            let mask = 1u64 << bit;
            if (self.bitmap[word] & mask) != 0 {
                return false; // Replay or duplicate
            }
            self.bitmap[word] |= mask;
            true
        }
    }
}

/// Thread-safe AEAD UDP packet cipher (ChaCha20-Poly1305) with replay protection.
pub struct SessionCipher {
    send_cipher: ChaCha20Poly1305,
    recv_cipher: ChaCha20Poly1305,
    send_dir: u8,
    recv_dir: u8,
    send_counter: AtomicU64,
    replay: Mutex<ReplayWindow>,
}

impl SessionCipher {
    pub fn new_host(h2c_key: &[u8; 32], c2h_key: &[u8; 32]) -> Self {
        Self {
            send_cipher: ChaCha20Poly1305::new(Key::from_slice(h2c_key)),
            recv_cipher: ChaCha20Poly1305::new(Key::from_slice(c2h_key)),
            send_dir: 1,
            recv_dir: 2,
            send_counter: AtomicU64::new(1),
            replay: Mutex::new(ReplayWindow::new()),
        }
    }

    pub fn new_client(h2c_key: &[u8; 32], c2h_key: &[u8; 32]) -> Self {
        Self {
            send_cipher: ChaCha20Poly1305::new(Key::from_slice(c2h_key)),
            recv_cipher: ChaCha20Poly1305::new(Key::from_slice(h2c_key)),
            send_dir: 2,
            recv_dir: 1,
            send_counter: AtomicU64::new(1),
            replay: Mutex::new(ReplayWindow::new()),
        }
    }

    fn make_nonce(dir: u8, counter: u64) -> [u8; 12] {
        let mut nonce = [0u8; 12];
        nonce[0] = dir;
        nonce[4..12].copy_from_slice(&counter.to_le_bytes());
        nonce
    }

    /// Takes a complete TurboStream packet (`PacketHeader` + plaintext payload)
    /// and returns `[PacketHeader (8B) | counter (8B) | ciphertext+tag]`.
    pub fn seal_packet(&self, raw_packet: &[u8]) -> Result<Vec<u8>> {
        if raw_packet.len() < PacketHeader::SIZE {
            return Err(anyhow!("Packet smaller than header"));
        }
        let header_bytes = &raw_packet[..PacketHeader::SIZE];
        let plaintext = &raw_packet[PacketHeader::SIZE..];

        let counter = self.send_counter.fetch_add(1, Ordering::Relaxed);
        let nonce_bytes = Self::make_nonce(self.send_dir, counter);
        let nonce = Nonce::from_slice(&nonce_bytes);

        let ciphertext = self
            .send_cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext,
                    aad: header_bytes,
                },
            )
            .map_err(|_| anyhow!("AEAD encryption failed"))?;

        let mut out = Vec::with_capacity(PacketHeader::SIZE + 8 + ciphertext.len());
        out.extend_from_slice(header_bytes);
        out.extend_from_slice(&counter.to_le_bytes());
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    /// Authenticates and decrypts an incoming UDP packet BEFORE updating anti-replay state.
    pub fn open_packet(&self, sealed: &[u8]) -> Result<(PacketHeader, Vec<u8>)> {
        if sealed.len() < MIN_SEALED_PACKET_SIZE {
            return Err(anyhow!("Sealed packet too small"));
        }

        let header_bytes = &sealed[..PacketHeader::SIZE];
        let header = PacketHeader::decode(header_bytes)?;
        let counter = u64::from_le_bytes(sealed[8..16].try_into().unwrap());
        let ciphertext = &sealed[16..];

        let nonce_bytes = Self::make_nonce(self.recv_dir, counter);
        let nonce = Nonce::from_slice(&nonce_bytes);

        // Verify Poly1305 tag FIRST so unauthenticated/spoofed packets cannot touch ReplayWindow
        let plaintext = self
            .recv_cipher
            .decrypt(
                nonce,
                Payload {
                    msg: ciphertext,
                    aad: header_bytes,
                },
            )
            .map_err(|_| anyhow!("AEAD authentication failed"))?;

        {
            let mut rw = self.replay.lock().unwrap();
            if !rw.check_and_mark(counter) {
                return Err(anyhow!("Replayed or stale packet (counter={})", counter));
            }
        }

        Ok((header, plaintext))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChannelId, PacketFlags};

    #[test]
    fn test_aead_roundtrip_and_anti_replay() {
        let psk = b"ts_test_secret_key_123";
        let c_nonce = random_bytes::<32>().unwrap();
        let h_nonce = random_bytes::<32>().unwrap();
        let (h2c, c2h) = derive_session_keys(psk, &c_nonce, &h_nonce);

        let host = SessionCipher::new_host(&h2c, &c2h);
        let client = SessionCipher::new_client(&h2c, &c2h);

        let hdr = PacketHeader {
            channel: ChannelId::Video,
            flags: PacketFlags::KEYFRAME,
            sequence: 42,
            timestamp_us: 9999,
        };
        let mut raw = vec![0u8; PacketHeader::SIZE + 5];
        hdr.encode(&mut raw).unwrap();
        raw[PacketHeader::SIZE..].copy_from_slice(b"hello");

        let sealed = host.seal_packet(&raw).unwrap();
        let (decoded_hdr, decoded_payload) = client.open_packet(&sealed).unwrap();
        assert_eq!(decoded_hdr.sequence, 42);
        assert_eq!(decoded_payload, b"hello");

        // Replay must fail
        assert!(client.open_packet(&sealed).is_err());

        // Tampering with header (AAD) must fail
        let mut tampered = sealed.clone();
        tampered[2] ^= 0xFF;
        assert!(client.open_packet(&tampered).is_err());

        // Forged packet with huge counter must NOT poison replay window
        let mut forged = sealed.clone();
        forged[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(client.open_packet(&forged).is_err());

        // Subsequent valid packet must still succeed
        let sealed2 = host.seal_packet(&raw).unwrap();
        assert!(client.open_packet(&sealed2).is_ok());
    }
}

