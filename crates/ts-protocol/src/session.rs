use crate::config::{
    HardwareTier, PairedClientRecord, QualityPreset, VideoCodec, MAX_BITRATE_MBPS, MAX_FPS,
    MAX_RESOLUTION_HEIGHT, MAX_RESOLUTION_WIDTH,
};
use crate::crypto::{
    compute_hmac, decrypt_blob, derive_session_keys, encrypt_blob, generate_secret_token,
    random_bytes, verify_hmac, SessionCipher,
};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

pub const HANDSHAKE_MAGIC: u32 = 0x54555242; // "TURB"
pub const PROTOCOL_VERSION: u32 = 4;
pub const MAX_HANDSHAKE_MSG_SIZE: usize = 4096;
pub const HANDSHAKE_IO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum HandshakeMode {
    Stream,
    Pair { client_name: String },
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct HandshakeRequest {
    pub magic: u32,
    pub version: u32,
    pub mode: HandshakeMode,
    pub client_nonce: [u8; 32],
    pub client_id: Option<String>,
    pub supported_codecs: Vec<VideoCodec>,
    pub hw_codecs: Vec<VideoCodec>,
    pub preferred_codec: VideoCodec,
    pub quality_preset: QualityPreset,
    pub hardware_tier: HardwareTier,
    pub width: u32,
    pub height: u32,
    pub refresh_rate: u32,
    pub match_resolution: bool,
    pub fps: u32,
    pub bitrate: u32,
    pub udp_port: u16,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct HandshakeChallenge {
    pub accepted: bool,
    pub host_nonce: [u8; 32],
    pub server_proof: [u8; 32],
    pub error_msg: Option<String>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct HandshakeAuth {
    pub client_proof: [u8; 32],
}

#[derive(Serialize, Deserialize, Debug)]
pub struct HandshakeResponse {
    pub accepted: bool,
    pub error_msg: Option<String>,
    pub negotiated_codec: VideoCodec,
    pub negotiated_fps: u32,
    pub negotiated_bitrate: u32,
    pub host_width: u32,
    pub host_height: u32,
    pub using_virtual_display: bool,
    pub assigned_client_id: Option<String>,
    pub encrypted_token: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct ActivePairingPin {
    pub pin: String,
    pub expires_at: Instant,
    pub attempts_left: u8,
}

#[derive(Debug, Clone)]
pub struct StreamNegotiation {
    pub codec: VideoCodec,
    pub fps: u32,
    pub bitrate: u32,
    pub host_width: u32,
    pub host_height: u32,
    pub using_virtual_display: bool,
}

pub enum HostHandshakeOutcome {
    Stream {
        stream: TcpStream,
        req: HandshakeRequest,
        cipher: Arc<SessionCipher>,
        negotiated: StreamNegotiation,
        client_label: String,
    },
    Paired {
        record: PairedClientRecord,
    },
}

pub trait HostAuthProvider: Send + Sync {
    fn lookup_stream_psk(&self, client_id: Option<&str>) -> Option<(Vec<u8>, String)>;
    fn active_pin_bytes(&self) -> Option<Vec<u8>>;
    fn record_pin_attempt(&self, success: bool);
    fn register_paired_client(&self, record: PairedClientRecord) -> Result<()>;
    fn negotiate_stream(&self, req: &HandshakeRequest) -> StreamNegotiation;
}

async fn write_framed<T: Serialize>(stream: &mut TcpStream, msg: &T) -> Result<()> {
    let encoded = bincode::serialize(msg)?;
    if encoded.len() > MAX_HANDSHAKE_MSG_SIZE {
        return Err(anyhow!("Handshake message too large"));
    }
    let len_bytes = (encoded.len() as u32).to_le_bytes();
    timeout(HANDSHAKE_IO_TIMEOUT, async {
        stream.write_all(&len_bytes).await?;
        stream.write_all(&encoded).await?;
        Ok::<(), anyhow::Error>(())
    })
    .await
    .map_err(|_| anyhow!("Handshake write timeout"))??;
    Ok(())
}

async fn read_framed<T: for<'de> Deserialize<'de>>(stream: &mut TcpStream) -> Result<T> {
    timeout(HANDSHAKE_IO_TIMEOUT, async {
        let mut len_buf = [0u8; 4];
        stream.read_exact(&mut len_buf).await?;
        let len = u32::from_le_bytes(len_buf) as usize;
        if len == 0 || len > MAX_HANDSHAKE_MSG_SIZE {
            return Err(anyhow!("Invalid handshake message length: {}", len));
        }

        let mut buf = vec![0u8; len];
        stream.read_exact(&mut buf).await?;
        let parsed: T = bincode::deserialize(&buf)?;
        Ok(parsed)
    })
    .await
    .map_err(|_| anyhow!("Handshake read timeout"))?
}

fn validate_request(req: &HandshakeRequest) -> Result<()> {
    if req.magic != HANDSHAKE_MAGIC {
        return Err(anyhow!("Invalid protocol magic"));
    }
    if req.version != PROTOCOL_VERSION {
        return Err(anyhow!(
            "Unsupported protocol version {} (expected {})",
            req.version,
            PROTOCOL_VERSION
        ));
    }
    if req.supported_codecs.len() > 8 || req.hw_codecs.len() > 8 {
        return Err(anyhow!("Too many codecs specified"));
    }
    if matches!(req.mode, HandshakeMode::Stream) {
        if req.width == 0
            || req.width > MAX_RESOLUTION_WIDTH
            || req.height == 0
            || req.height > MAX_RESOLUTION_HEIGHT
        {
            return Err(anyhow!("Invalid display dimensions"));
        }
        if req.fps > MAX_FPS || req.refresh_rate > 500 || req.bitrate > MAX_BITRATE_MBPS {
            return Err(anyhow!("Invalid stream parameters"));
        }
        if req.udp_port == 0 {
            return Err(anyhow!("Invalid UDP port"));
        }
    }
    Ok(())
}

pub async fn host_handshake(
    listener: &TcpListener,
    auth: &dyn HostAuthProvider,
) -> Result<HostHandshakeOutcome> {
    let (mut stream, addr) = listener.accept().await?;
    tracing::info!("Handshake connection from {}", addr);

    let req: HandshakeRequest = read_framed(&mut stream).await?;
    if let Err(e) = validate_request(&req) {
        let _ = write_framed(
            &mut stream,
            &HandshakeChallenge {
                accepted: false,
                host_nonce: [0u8; 32],
                server_proof: [0u8; 32],
                error_msg: Some(e.to_string()),
            },
        )
        .await;
        return Err(e);
    }

    let host_nonce = random_bytes::<32>()?;
    let ver_bytes = req.version.to_le_bytes();

    match &req.mode {
        HandshakeMode::Pair { client_name } => {
            let mut safe_name = client_name.trim().to_string();
            if safe_name.is_empty() {
                safe_name = format!("Client-{}", addr.ip());
            }
            if safe_name.len() > 64 {
                safe_name.truncate(64);
            }

            let Some(psk) = auth.active_pin_bytes() else {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let _ = write_framed(
                    &mut stream,
                    &HandshakeChallenge {
                        accepted: false,
                        host_nonce: [0u8; 32],
                        server_proof: [0u8; 32],
                        error_msg: Some("No active pairing PIN on host. Generate a PIN in Host GUI first.".into()),
                    },
                )
                .await;
                return Err(anyhow!("Pairing requested by {} without active PIN", addr));
            };

            let server_proof = compute_hmac(
                &psk,
                &[b"ts-pair-server-v3", &req.client_nonce, &host_nonce, &ver_bytes],
            )?;

            write_framed(
                &mut stream,
                &HandshakeChallenge {
                    accepted: true,
                    host_nonce,
                    server_proof,
                    error_msg: None,
                },
            )
            .await?;

            let auth_msg: HandshakeAuth = read_framed(&mut stream).await?;
            let ok = verify_hmac(
                &psk,
                &[b"ts-pair-client-v3", &req.client_nonce, &host_nonce, &ver_bytes],
                &auth_msg.client_proof,
            )?;
            auth.record_pin_attempt(ok);

            if !ok {
                tokio::time::sleep(Duration::from_millis(900)).await;
                let _ = write_framed(
                    &mut stream,
                    &HandshakeResponse {
                        accepted: false,
                        error_msg: Some("Invalid pairing PIN".into()),
                        negotiated_codec: VideoCodec::H264,
                        negotiated_fps: 60,
                        negotiated_bitrate: 15,
                        host_width: 0,
                        host_height: 0,
                        using_virtual_display: false,
                        assigned_client_id: None,
                        encrypted_token: None,
                    },
                )
                .await;
                return Err(anyhow!("Pairing PIN mismatch from {}", addr));
            }

            let new_token = generate_secret_token()?;
            let id_bytes = random_bytes::<8>()?;
            let client_id = format!(
                "cli_{}",
                id_bytes.iter().map(|b| format!("{:02x}", b)).collect::<String>()
            );
            let now_unix = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();

            let record = PairedClientRecord {
                client_id: client_id.clone(),
                name: safe_name,
                token: new_token.clone(),
                created_unix: now_unix,
            };
            auth.register_paired_client(record.clone())?;

            let (h2c, _) = derive_session_keys(&psk, &req.client_nonce, &host_nonce);
            let encrypted_token = encrypt_blob(&h2c, new_token.as_bytes())?;

            write_framed(
                &mut stream,
                &HandshakeResponse {
                    accepted: true,
                    error_msg: None,
                    negotiated_codec: VideoCodec::H264,
                    negotiated_fps: 60,
                    negotiated_bitrate: 15,
                    host_width: 0,
                    host_height: 0,
                    using_virtual_display: false,
                    assigned_client_id: Some(client_id),
                    encrypted_token: Some(encrypted_token),
                },
            )
            .await?;

            Ok(HostHandshakeOutcome::Paired { record })
        }
        HandshakeMode::Stream => {
            let Some((psk, client_label)) = auth.lookup_stream_psk(req.client_id.as_deref()) else {
                tokio::time::sleep(Duration::from_millis(800)).await;
                let _ = write_framed(
                    &mut stream,
                    &HandshakeChallenge {
                        accepted: false,
                        host_nonce: [0u8; 32],
                        server_proof: [0u8; 32],
                        error_msg: Some("Unknown or revoked client credentials".into()),
                    },
                )
                .await;
                return Err(anyhow!("Rejected unknown client {:?} from {}", req.client_id, addr));
            };

            let server_proof = compute_hmac(
                &psk,
                &[b"ts-server-proof-v3", &req.client_nonce, &host_nonce, &ver_bytes],
            )?;

            write_framed(
                &mut stream,
                &HandshakeChallenge {
                    accepted: true,
                    host_nonce,
                    server_proof,
                    error_msg: None,
                },
            )
            .await?;

            let auth_msg: HandshakeAuth = read_framed(&mut stream).await?;
            let port_bytes = req.udp_port.to_le_bytes();
            let ok = verify_hmac(
                &psk,
                &[
                    b"ts-client-proof-v3",
                    &req.client_nonce,
                    &host_nonce,
                    &ver_bytes,
                    &port_bytes,
                ],
                &auth_msg.client_proof,
            )?;

            if !ok {
                tokio::time::sleep(Duration::from_millis(800)).await;
                let _ = write_framed(
                    &mut stream,
                    &HandshakeResponse {
                        accepted: false,
                        error_msg: Some("Authentication failed (invalid secret or revoked client)".into()),
                        negotiated_codec: VideoCodec::H264,
                        negotiated_fps: 60,
                        negotiated_bitrate: 15,
                        host_width: 0,
                        host_height: 0,
                        using_virtual_display: false,
                        assigned_client_id: None,
                        encrypted_token: None,
                    },
                )
                .await;
                return Err(anyhow!("Client {} failed authentication", addr));
            }

            let negotiated = auth.negotiate_stream(&req);

            write_framed(
                &mut stream,
                &HandshakeResponse {
                    accepted: true,
                    error_msg: None,
                    negotiated_codec: negotiated.codec,
                    negotiated_fps: negotiated.fps,
                    negotiated_bitrate: negotiated.bitrate,
                    host_width: negotiated.host_width,
                    host_height: negotiated.host_height,
                    using_virtual_display: negotiated.using_virtual_display,
                    assigned_client_id: None,
                    encrypted_token: None,
                },
            )
            .await?;

            let (h2c, c2h) = derive_session_keys(&psk, &req.client_nonce, &host_nonce);
            let cipher = Arc::new(SessionCipher::new_host(&h2c, &c2h));

            Ok(HostHandshakeOutcome::Stream {
                stream,
                req,
                cipher,
                negotiated,
                client_label,
            })
        }
    }
}

pub async fn client_handshake(
    host: &str,
    port: u16,
    mut req: HandshakeRequest,
    psk: &[u8],
) -> Result<(TcpStream, Arc<SessionCipher>, StreamNegotiation)> {
    req.magic = HANDSHAKE_MAGIC;
    req.version = PROTOCOL_VERSION;
    req.mode = HandshakeMode::Stream;
    req.client_nonce = random_bytes::<32>()?;

    let mut stream = timeout(HANDSHAKE_IO_TIMEOUT, TcpStream::connect((host, port)))
        .await
        .map_err(|_| anyhow!("TCP connect timeout"))??;

    write_framed(&mut stream, &req).await?;

    let challenge: HandshakeChallenge = read_framed(&mut stream).await?;
    if !challenge.accepted {
        return Err(anyhow!(
            "Host rejected handshake: {}",
            challenge.error_msg.unwrap_or_default()
        ));
    }

    let ver_bytes = req.version.to_le_bytes();
    let server_ok = verify_hmac(
        psk,
        &[
            b"ts-server-proof-v3",
            &req.client_nonce,
            &challenge.host_nonce,
            &ver_bytes,
        ],
        &challenge.server_proof,
    )?;
    if !server_ok {
        return Err(anyhow!(
            "Host authentication failed! Check your secret/pairing or beware of MITM."
        ));
    }

    let port_bytes = req.udp_port.to_le_bytes();
    let client_proof = compute_hmac(
        psk,
        &[
            b"ts-client-proof-v3",
            &req.client_nonce,
            &challenge.host_nonce,
            &ver_bytes,
            &port_bytes,
        ],
    )?;

    write_framed(&mut stream, &HandshakeAuth { client_proof }).await?;

    let resp: HandshakeResponse = read_framed(&mut stream).await?;
    if !resp.accepted {
        return Err(anyhow!(
            "Handshake rejected: {}",
            resp.error_msg.unwrap_or_default()
        ));
    }

    let (h2c, c2h) = derive_session_keys(psk, &req.client_nonce, &challenge.host_nonce);
    let cipher = Arc::new(SessionCipher::new_client(&h2c, &c2h));

    let negotiated = StreamNegotiation {
        codec: resp.negotiated_codec,
        fps: resp.negotiated_fps,
        bitrate: resp.negotiated_bitrate,
        host_width: resp.host_width,
        host_height: resp.host_height,
        using_virtual_display: resp.using_virtual_display,
    };

    Ok((stream, cipher, negotiated))
}

/// Pair this client with a host using a one-time 6-digit PIN shown on the host.
/// Returns `(assigned_client_id, assigned_secret_token)`.
pub async fn client_pair_with_pin(
    host: &str,
    port: u16,
    client_name: &str,
    pin: &str,
) -> Result<(String, String)> {
    let client_nonce = random_bytes::<32>()?;
    let req = HandshakeRequest {
        magic: HANDSHAKE_MAGIC,
        version: PROTOCOL_VERSION,
        mode: HandshakeMode::Pair {
            client_name: client_name.to_string(),
        },
        client_nonce,
        client_id: None,
        supported_codecs: vec![VideoCodec::H264],
        hw_codecs: Vec::new(),
        preferred_codec: VideoCodec::Auto,
        quality_preset: QualityPreset::Auto,
        hardware_tier: HardwareTier::Balanced,
        width: 1920,
        height: 1080,
        refresh_rate: 60,
        match_resolution: false,
        fps: 60,
        bitrate: 20,
        udp_port: port + 1,
    };

    let psk = pin.trim().as_bytes();
    let mut stream = timeout(HANDSHAKE_IO_TIMEOUT, TcpStream::connect((host, port)))
        .await
        .map_err(|_| anyhow!("TCP connect timeout"))??;

    write_framed(&mut stream, &req).await?;

    let challenge: HandshakeChallenge = read_framed(&mut stream).await?;
    if !challenge.accepted {
        return Err(anyhow!(
            "Host rejected pairing: {}",
            challenge.error_msg.unwrap_or_default()
        ));
    }

    let ver_bytes = req.version.to_le_bytes();
    let server_ok = verify_hmac(
        psk,
        &[b"ts-pair-server-v3", &client_nonce, &challenge.host_nonce, &ver_bytes],
        &challenge.server_proof,
    )?;
    if !server_ok {
        return Err(anyhow!("Wrong PIN or host mismatch"));
    }

    let client_proof = compute_hmac(
        psk,
        &[b"ts-pair-client-v3", &client_nonce, &challenge.host_nonce, &ver_bytes],
    )?;
    write_framed(&mut stream, &HandshakeAuth { client_proof }).await?;

    let resp: HandshakeResponse = read_framed(&mut stream).await?;
    if !resp.accepted {
        return Err(anyhow!(
            "Pairing rejected: {}",
            resp.error_msg.unwrap_or_default()
        ));
    }

    let (h2c, _) = derive_session_keys(psk, &client_nonce, &challenge.host_nonce);
    let enc_token = resp
        .encrypted_token
        .ok_or_else(|| anyhow!("Host did not provide encrypted pairing token"))?;
    let token_bytes = decrypt_blob(&h2c, &enc_token)?;
    let token = String::from_utf8(token_bytes)?;
    let client_id = resp
        .assigned_client_id
        .ok_or_else(|| anyhow!("Host did not assign client ID"))?;

    Ok((client_id, token))
}
