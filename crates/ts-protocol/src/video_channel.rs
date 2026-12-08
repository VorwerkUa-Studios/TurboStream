use crate::{ChannelId, PacketFlags, PacketHeader};
use anyhow::Result;
use std::collections::{BTreeMap, HashMap};

/// Represents a completely reassembled video frame
#[derive(Debug, Clone)]
pub struct ReassembledFrame {
    pub frame_id: u32,
    pub is_keyframe: bool,
    pub timestamp_us: u32,
    pub payload: Vec<u8>,
}

pub struct VideoReassembler {
    frames: HashMap<u32, (u32, bool, u16, BTreeMap<u16, Vec<u8>>)>,
    next_frame_id: Option<u32>,
    highest_frame_id: u32,
    waiting_for_keyframe: bool,
}

impl VideoReassembler {
    pub fn new() -> Self {
        Self {
            frames: HashMap::new(),
            next_frame_id: None,
            highest_frame_id: 0,
            waiting_for_keyframe: true, // Request IDR on stream startup!
        }
    }

    pub fn is_waiting_for_keyframe(&self) -> bool {
        self.waiting_for_keyframe
    }

    pub fn input_packet(&mut self, header: &PacketHeader, payload: &[u8]) -> Result<Vec<ReassembledFrame>> {
        if payload.len() < 8 {
            return Err(anyhow::anyhow!("Payload too small for video header"));
        }

        let frame_id = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
        let frag_idx = u16::from_be_bytes([payload[4], payload[5]]);
        let total_frags = u16::from_be_bytes([payload[6], payload[7]]);

        if total_frags == 0 || total_frags > 2048 || frag_idx >= total_frags {
            return Err(anyhow::anyhow!(
                "Invalid video fragment header: frag_idx={}, total_frags={}",
                frag_idx,
                total_frags
            ));
        }

        let frame_payload = &payload[8..];
        let is_keyframe = header.flags.contains(PacketFlags::KEYFRAME);

        // Ignore packets for frames that were already completed and yielded
        if let Some(next_id) = self.next_frame_id {
            if frame_id < next_id {
                return Ok(Vec::new());
            }
        }

        self.highest_frame_id = self.highest_frame_id.max(frame_id);

        // If a keyframe fragment arrives while we are waiting, adjust next_frame_id to jump to it
        if is_keyframe {
            if let Some(next_id) = self.next_frame_id {
                if frame_id > next_id {
                    // New keyframe arrived: skip any stalled P-frames and point to this keyframe
                    self.next_frame_id = Some(frame_id);
                    self.frames.retain(|&id, _| id >= frame_id);
                }
            } else {
                self.next_frame_id = Some(frame_id);
            }
        }

        // While waiting for a keyframe, discard all non-keyframe packets
        // This ensures the decoder NEVER receives corrupt P-frames without reference!
        if self.waiting_for_keyframe && !is_keyframe {
            return Ok(Vec::new());
        }

        if !self.frames.contains_key(&frame_id) && self.frames.len() >= 32 {
            // Evict oldest buffered frame to bound memory under packet floods
            if let Some(&oldest_id) = self.frames.keys().min() {
                self.frames.remove(&oldest_id);
            }
        }

        let entry = self.frames.entry(frame_id).or_insert_with(|| {
            (header.timestamp_us, is_keyframe, total_frags, BTreeMap::new())
        });
        if entry.2 != total_frags {
            return Err(anyhow::anyhow!("Mismatched total_frags for frame {}", frame_id));
        }
        entry.3.insert(frag_idx, frame_payload.to_vec());

        let mut yielded = Vec::new();

        // Try to yield complete frames in strict sequential order
        while let Some(next_id) = self.next_frame_id {
            if let Some(entry) = self.frames.get(&next_id) {
                if entry.3.len() as u16 == entry.2 {
                    // Frame next_id is complete — assemble and yield it!
                    let (ts, is_key, _, frags) = self.frames.remove(&next_id).unwrap();

                    let mut full_payload = Vec::with_capacity(frags.values().map(|v| v.len()).sum());
                    for (_, frag) in frags {
                        full_payload.extend_from_slice(&frag);
                    }

                    // Once a keyframe is completely assembled and yielded, we are officially in sync!
                    if is_key {
                        self.waiting_for_keyframe = false;
                    }

                    yielded.push(ReassembledFrame {
                        frame_id: next_id,
                        is_keyframe: is_key,
                        timestamp_us: ts,
                        payload: full_payload,
                    });

                    self.next_frame_id = Some(next_id + 1);
                    continue;
                }
            }

            // Frame next_id is incomplete.
            // If waiting for keyframe, do not count P-frames towards timeout.
            if self.waiting_for_keyframe {
                break;
            }

            // At 60fps, 10 frames gap = ~166ms. This gives NACK ample time to recover missing packets.
            // If still incomplete after 10 newer frames, the reference frame is lost.
            // Halt stream on clean freeze and request a fresh IDR keyframe to restore video!
            if self.highest_frame_id >= next_id + 10 {
                self.frames.clear();
                self.waiting_for_keyframe = true;
                break;
            }

            break;
        }

        Ok(yielded)
    }
}

/// Splits a large H.264 NAL unit/frame into MTU-sized UDP payloads
pub fn packetize_video_frame(
    frame_id: u32,
    timestamp_us: u32,
    is_keyframe: bool,
    payload: &[u8],
    max_payload_size: usize,
) -> Vec<Vec<u8>> {
    let frag_payload_size = max_payload_size - 8; // 8 bytes for video header
    let total_frags = (payload.len() as f64 / frag_payload_size as f64).ceil() as u16;
    
    let mut packets = Vec::with_capacity(total_frags as usize);

    for frag_idx in 0..total_frags {
        let start = (frag_idx as usize) * frag_payload_size;
        let end = ((start + frag_payload_size).min(payload.len())) as usize;
        let frag_data = &payload[start..end];

        let mut packet = vec![0u8; PacketHeader::SIZE + 8 + frag_data.len()];
        
        let mut flags = PacketFlags::FRAGMENT;
        if is_keyframe {
            flags |= PacketFlags::KEYFRAME;
        }

        let header = PacketHeader {
            channel: ChannelId::Video,
            flags,
            sequence: 0, // Set by the socket sender
            timestamp_us,
        };

        header.encode(&mut packet).unwrap();
        
        // Video Header (8 bytes)
        packet[8..12].copy_from_slice(&frame_id.to_be_bytes());
        packet[12..14].copy_from_slice(&frag_idx.to_be_bytes());
        packet[14..16].copy_from_slice(&total_frags.to_be_bytes());
        
        // Data
        packet[16..].copy_from_slice(frag_data);

        packets.push(packet);
    }

    packets
}
