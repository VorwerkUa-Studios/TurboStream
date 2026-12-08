use crate::{PacketFlags, PacketHeader};
use std::collections::HashMap;

/// Simple Forward Error Correction (FEC) for Audio.
/// For every N packets, we generate 1 XOR parity packet.
/// If any 1 packet in the group is lost, it can be recovered using the parity packet.
pub const FEC_GROUP_SIZE: u16 = 4;

pub struct AudioFecEncoder {
    buffer: Vec<Vec<u8>>,
    sequence_start: u16,
}

impl AudioFecEncoder {
    pub fn new() -> Self {
        Self {
            buffer: Vec::with_capacity(FEC_GROUP_SIZE as usize),
            sequence_start: 0,
        }
    }

    /// Feeds an audio packet payload. Returns (parity_payload, group_start_seq) if group is filled.
    pub fn input(&mut self, payload: &[u8], sequence: u16) -> Option<(Vec<u8>, u16)> {
        if self.buffer.is_empty() {
            self.sequence_start = sequence;
        }

        self.buffer.push(payload.to_vec());

        if self.buffer.len() == FEC_GROUP_SIZE as usize {
            // Find max length (we store lengths in the parity packet too!)
            // A robust XOR FEC also needs to recover the original length of the lost packet.
            // For simplicity, we assume Opus packets are similar in size, 
            // but we MUST encode lengths to recover perfectly. 
            // 2 bytes per length * FEC_GROUP_SIZE
            let header_len = (FEC_GROUP_SIZE * 2) as usize;
            let max_payload = self.buffer.iter().map(|p| p.len()).max().unwrap_or(0);
            
            let mut parity = vec![0u8; header_len + max_payload];

            for (i, p) in self.buffer.iter().enumerate() {
                // XOR lengths
                let len_bytes = (p.len() as u16).to_be_bytes();
                parity[i * 2] ^= len_bytes[0];
                parity[i * 2 + 1] ^= len_bytes[1];

                // XOR payloads
                for j in 0..p.len() {
                    parity[header_len + j] ^= p[j];
                }
            }

            self.buffer.clear();
            Some((parity, self.sequence_start))
        } else {
            None
        }
    }
}

pub struct FecGroup {
    pub packets: HashMap<u16, Vec<u8>>, // seq -> payload
    pub parity: Option<Vec<u8>>,
}

impl FecGroup {
    pub fn new() -> Self {
        Self {
            packets: HashMap::new(),
            parity: None,
        }
    }
}

pub struct AudioFecDecoder {
    groups: HashMap<u16, FecGroup>, // group_id (seq / FEC_GROUP_SIZE) -> group
    last_played_seq: u16,
}

impl AudioFecDecoder {
    pub fn new() -> Self {
        Self {
            groups: HashMap::new(),
            last_played_seq: 0,
        }
    }

    /// Feeds an incoming packet (either media or FEC).
    /// Immediately emits regular audio packets for zero-latency streaming.
    /// When parity packet arrives, recovers missing packets if any.
    pub fn input_packet(&mut self, header: &PacketHeader, payload: &[u8]) -> Vec<(u16, Option<Vec<u8>>)> {
        let is_fec = header.flags.contains(PacketFlags::FEC_PARITY);
        let mut ready_packets = Vec::new();
        
        let group_id = if is_fec {
            header.sequence // The FEC packet's sequence is the group start
        } else {
            header.sequence - (header.sequence % FEC_GROUP_SIZE)
        };

        let group = self.groups.entry(group_id).or_insert_with(FecGroup::new);

        if is_fec {
            group.parity = Some(payload.to_vec());
        } else {
            group.packets.insert(header.sequence, payload.to_vec());
            // Immediately emit regular packets for zero-latency playback!
            ready_packets.push((header.sequence, Some(payload.to_vec())));
            self.last_played_seq = header.sequence;
        }

        let expected_count = FEC_GROUP_SIZE as usize;

        if group.packets.len() == expected_count {
            // All packets in the group arrived normally, group is done
            self.groups.remove(&group_id);
        } else if group.packets.len() == expected_count - 1 && group.parity.is_some() {
            // Exactly 1 packet was lost in this group, and we have parity! Recover it.
            let mut missing_seq = 0;
            for seq in group_id..(group_id + FEC_GROUP_SIZE) {
                if !group.packets.contains_key(&seq) {
                    missing_seq = seq;
                    break;
                }
            }

            let parity = group.parity.as_ref().unwrap();
            let header_len = (FEC_GROUP_SIZE * 2) as usize;
            
            if parity.len() >= header_len {
                let missing_idx = (missing_seq - group_id) as usize;
                
                let mut recovered_len_bytes = [parity[missing_idx * 2], parity[missing_idx * 2 + 1]];
                for (seq, p) in &group.packets {
                    let idx = (seq - group_id) as usize;
                    let len_bytes = (p.len() as u16).to_be_bytes();
                    recovered_len_bytes[idx % 2] ^= len_bytes[0];
                    recovered_len_bytes[(idx + 1) % 2] ^= len_bytes[1];
                }
                
                let recovered_len = u16::from_be_bytes(recovered_len_bytes) as usize;

                if recovered_len + header_len <= parity.len() {
                    let mut recovered_payload = vec![0u8; recovered_len];
                    for i in 0..recovered_len {
                        let mut byte = parity[header_len + i];
                        for p in group.packets.values() {
                            if i < p.len() {
                                byte ^= p[i];
                            }
                        }
                        recovered_payload[i] = byte;
                    }
                    // Emit only the recovered missing packet!
                    ready_packets.push((missing_seq, Some(recovered_payload)));
                }
            }
            self.groups.remove(&group_id);
        }

        // Garbage collect old groups to prevent memory leaks if packets are totally lost
        self.groups.retain(|&id, _| {
            let age = header.sequence.wrapping_sub(id);
            age < FEC_GROUP_SIZE * 4 // Keep around 4 groups max
        });

        ready_packets
    }
}
