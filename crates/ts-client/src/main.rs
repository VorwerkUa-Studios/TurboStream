#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

pub mod audio;
pub mod gui;
pub mod video;

use crate::audio::{AudioSettings, AudioSystem};
use crate::gui::{ClientLiveIpc, ClientLiveTelemetry};
use crate::video::decoder::{probe_client_capabilities, DecodedFrame, VideoDecoder};
use ts_protocol::{
    client_handshake, load_client_config, HandshakeMode, HandshakeRequest, HostControlCommand,
    QualityPreset, ResolutionMode, SessionCipher, VideoCodec, HANDSHAKE_MAGIC, PROTOCOL_VERSION,
};
use ts_protocol::{ChannelId, InputEvent, PacketFlags, PacketHeader};
use ts_protocol::video_channel::VideoReassembler;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use anyhow::Result;
use clap::Parser;
use tracing::{info, Level};
use tracing_subscriber::FmtSubscriber;

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

fn map_sdl_scancode_to_win(scancode: sdl2::keyboard::Scancode) -> Option<(u16, u16, bool)> {
    use sdl2::keyboard::Scancode;
    let (vk, scan, extended) = match scancode {
        Scancode::Escape => (0x1B, 0x01, false),
        Scancode::Num1 => (0x31, 0x02, false),
        Scancode::Num2 => (0x32, 0x03, false),
        Scancode::Num3 => (0x33, 0x04, false),
        Scancode::Num4 => (0x34, 0x05, false),
        Scancode::Num5 => (0x35, 0x06, false),
        Scancode::Num6 => (0x36, 0x07, false),
        Scancode::Num7 => (0x37, 0x08, false),
        Scancode::Num8 => (0x38, 0x09, false),
        Scancode::Num9 => (0x39, 0x0A, false),
        Scancode::Num0 => (0x30, 0x0B, false),
        Scancode::Minus => (0xBD, 0x0C, false),
        Scancode::Equals => (0xBB, 0x0D, false),
        Scancode::Backspace => (0x08, 0x0E, false),
        Scancode::Tab => (0x09, 0x0F, false),
        Scancode::Q => (0x51, 0x10, false),
        Scancode::W => (0x57, 0x11, false),
        Scancode::E => (0x45, 0x12, false),
        Scancode::R => (0x52, 0x13, false),
        Scancode::T => (0x54, 0x14, false),
        Scancode::Y => (0x59, 0x15, false),
        Scancode::U => (0x55, 0x16, false),
        Scancode::I => (0x49, 0x17, false),
        Scancode::O => (0x4F, 0x18, false),
        Scancode::P => (0x50, 0x19, false),
        Scancode::LeftBracket => (0xDB, 0x1A, false),
        Scancode::RightBracket => (0xDD, 0x1B, false),
        Scancode::Return => (0x0D, 0x1C, false),
        Scancode::LCtrl => (0x11, 0x1D, false),
        Scancode::A => (0x41, 0x1E, false),
        Scancode::S => (0x53, 0x1F, false),
        Scancode::D => (0x44, 0x20, false),
        Scancode::F => (0x46, 0x21, false),
        Scancode::G => (0x47, 0x22, false),
        Scancode::H => (0x48, 0x23, false),
        Scancode::J => (0x4A, 0x24, false),
        Scancode::K => (0x4B, 0x25, false),
        Scancode::L => (0x4C, 0x26, false),
        Scancode::Semicolon => (0xBA, 0x27, false),
        Scancode::Apostrophe => (0xDE, 0x28, false),
        Scancode::Grave => (0xC0, 0x29, false),
        Scancode::LShift => (0x10, 0x2A, false),
        Scancode::Backslash => (0xDC, 0x2B, false),
        Scancode::Z => (0x5A, 0x2C, false),
        Scancode::X => (0x58, 0x2D, false),
        Scancode::C => (0x43, 0x2E, false),
        Scancode::V => (0x56, 0x2F, false),
        Scancode::B => (0x42, 0x30, false),
        Scancode::N => (0x4E, 0x31, false),
        Scancode::M => (0x4D, 0x32, false),
        Scancode::Comma => (0xBC, 0x33, false),
        Scancode::Period => (0xBE, 0x34, false),
        Scancode::Slash => (0xBF, 0x35, false),
        Scancode::RShift => (0x10, 0x36, false),
        Scancode::KpMultiply => (0x6A, 0x37, false),
        Scancode::LAlt => (0x12, 0x38, false),
        Scancode::Space => (0x20, 0x39, false),
        Scancode::CapsLock => (0x14, 0x3A, false),
        Scancode::F1 => (0x70, 0x3B, false),
        Scancode::F2 => (0x71, 0x3C, false),
        Scancode::F3 => (0x72, 0x3D, false),
        Scancode::F4 => (0x73, 0x3E, false),
        Scancode::F5 => (0x74, 0x3F, false),
        Scancode::F6 => (0x75, 0x40, false),
        Scancode::F7 => (0x76, 0x41, false),
        Scancode::F8 => (0x77, 0x42, false),
        Scancode::F9 => (0x78, 0x43, false),
        Scancode::F10 => (0x79, 0x44, false),
        Scancode::NumLockClear => (0x90, 0x45, false),
        Scancode::ScrollLock => (0x91, 0x46, false),
        Scancode::Kp7 => (0x67, 0x47, false),
        Scancode::Kp8 => (0x68, 0x48, false),
        Scancode::Kp9 => (0x69, 0x49, false),
        Scancode::KpMinus => (0x6D, 0x4A, false),
        Scancode::Kp4 => (0x64, 0x4B, false),
        Scancode::Kp5 => (0x65, 0x4C, false),
        Scancode::Kp6 => (0x66, 0x4D, false),
        Scancode::KpPlus => (0x6B, 0x4E, false),
        Scancode::Kp1 => (0x61, 0x4F, false),
        Scancode::Kp2 => (0x62, 0x50, false),
        Scancode::Kp3 => (0x63, 0x51, false),
        Scancode::Kp0 => (0x60, 0x52, false),
        Scancode::KpPeriod => (0x6E, 0x53, false),
        Scancode::F11 => (0x7A, 0x57, false),
        Scancode::F12 => (0x7B, 0x58, false),
        Scancode::KpEnter => (0x0D, 0x1C, true),
        Scancode::RCtrl => (0x11, 0x1D, true),
        Scancode::KpDivide => (0x6F, 0x35, true),
        Scancode::PrintScreen => (0x2C, 0x37, true),
        Scancode::RAlt => (0x12, 0x38, true),
        Scancode::Home => (0x24, 0x47, true),
        Scancode::Up => (0x26, 0x48, true),
        Scancode::PageUp => (0x21, 0x49, true),
        Scancode::Left => (0x25, 0x4B, true),
        Scancode::Right => (0x27, 0x4D, true),
        Scancode::End => (0x23, 0x4F, true),
        Scancode::Down => (0x28, 0x50, true),
        Scancode::PageDown => (0x22, 0x51, true),
        Scancode::Insert => (0x2D, 0x52, true),
        Scancode::Delete => (0x2E, 0x53, true),
        Scancode::LGui => (0x5B, 0x5B, true),
        Scancode::RGui => (0x5C, 0x5C, true),
        Scancode::Application => (0x5D, 0x5D, true),
        _ => return None,
    };
    Some((vk, scan, extended))
}

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Args {
    #[arg(short = 'H', long)]
    host: Option<String>,
    #[arg(short, long)]
    port: Option<u16>,
    #[arg(short, long)]
    bitrate: Option<u32>,
    #[arg(short, long)]
    fps: Option<u32>,
    /// Preferred video codec override (auto, h264, hevc, av1)
    #[arg(long)]
    codec: Option<String>,
    #[arg(long, default_value_t = false)]
    no_vaapi: bool,
    #[arg(long, default_value_t = false)]
    no_mic: bool,
    #[arg(long, default_value_t = false)]
    windowed: bool,
    /// Shared secret key from host (or set TURBOSTREAM_SECRET / ~/.config/turbostream/secret)
    #[arg(short, long)]
    secret: Option<String>,
    /// Launch streaming mode directly (used by GUI launcher)
    #[arg(long, default_value_t = false)]
    stream: bool,
    /// Connect using a saved host profile ID from client.toml
    #[arg(long)]
    profile_id: Option<String>,
}

struct ClientTelemetryCounters {
    decoder_backend: Mutex<String>,
    nacks_sent: AtomicU64,
    idrs_requested: AtomicU64,
}

/// Receive UDP packets, demux by channel, send video frames to render channel
async fn recv_loop(
    socket: Arc<UdpSocket>,
    video_tx: mpsc::Sender<DecodedFrame>,
    game_tx: mpsc::Sender<Vec<u8>>,
    host_addr: std::net::SocketAddr,
    input_channel: ts_protocol::input_channel::InputChannel,
    clip_tx: mpsc::Sender<String>,
    recycle_rx: std::sync::mpsc::Receiver<(Vec<u8>, Vec<u8>)>,
    cipher: Arc<SessionCipher>,
    negotiated_codec: VideoCodec,
    host_w: u32,
    host_h: u32,
    force_software: bool,
    telemetry: Arc<ClientTelemetryCounters>,
) -> Result<()> {
    use ts_protocol::audio_channel::AudioFecDecoder;
    let mut buf = [0u8; 65536];
    let (h264_tx, mut h264_rx) = mpsc::channel::<Vec<u8>>(128);
    let video_tx_clone = video_tx.clone();
    let tele_dec = telemetry.clone();
    std::thread::Builder::new()
        .name("video-decoder".into())
        .spawn(move || {
            let mut decoder = match VideoDecoder::new(
                negotiated_codec,
                host_w.max(640),
                host_h.max(480),
                force_software,
            ) {
                Ok(d) => d,
                Err(e) => {
                    tracing::error!("Failed to initialize VideoDecoder: {}", e);
                    return;
                }
            };
            *tele_dec.decoder_backend.lock().unwrap() = decoder.backend_name().to_string();

            while let Some(nal_data) = h264_rx.blocking_recv() {
                let recycled = recycle_rx.try_recv().ok();
                match decoder.decode_recycled(&nal_data, recycled) {
                    Ok(Some(frame)) => {
                        let _ = video_tx_clone.blocking_send(frame);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        tracing::warn!("H.264 decode error: {}", e);
                    }
                }
            }
        })
        .expect("Failed to spawn video decoder thread");

    let mut audio_fec = AudioFecDecoder::new();
    let mut reassembler = VideoReassembler::new();

    tracing::info!("Client receive loop started");

    let mut expected_video_seq: Option<u16> = None;
    let mut last_idr_request = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let mut pending_nacks: std::collections::HashMap<u16, (std::time::Instant, u8)> = std::collections::HashMap::new();
    let mut last_nack_check = std::time::Instant::now();

    loop {
        let (len, addr) = socket.recv_from(&mut buf).await?;
        if addr.ip() != host_addr.ip() {
            continue;
        }

        let (header, payload_vec) = match cipher.open_packet(&buf[..len]) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let payload = payload_vec.as_slice();

        match header.channel {
            ChannelId::Video => {
                let seq = header.sequence;
                pending_nacks.remove(&seq);

                let now = std::time::Instant::now();
                if let Some(expected) = expected_video_seq {
                    let diff = seq.wrapping_sub(expected) as i16;
                    if diff > 0 && diff < 300 {
                        // Lost or reordered packets detected: send deduped NACKs capped per gap
                        let nacks_to_send = (diff as u16).min(32);
                        for i in 0..nacks_to_send {
                            if pending_nacks.len() >= 256 {
                                break;
                            }
                            let missing_seq = expected.wrapping_add(i);
                            if pending_nacks.contains_key(&missing_seq) {
                                continue;
                            }
                            pending_nacks.insert(missing_seq, (now, 1));
                            let nack_header = PacketHeader {
                                channel: ChannelId::Video,
                                flags: PacketFlags::NACK,
                                sequence: 0,
                                timestamp_us: 0,
                            };
                            let mut nack_pkt = vec![0u8; PacketHeader::SIZE + 2];
                            nack_header.encode(&mut nack_pkt).unwrap();
                            nack_pkt[PacketHeader::SIZE..].copy_from_slice(&missing_seq.to_be_bytes());
                            if let Ok(sealed) = cipher.seal_packet(&nack_pkt) {
                                if socket.send_to(&sealed, host_addr).await.is_ok() {
                                    telemetry.nacks_sent.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                    } else if diff >= 300 || diff < -300 {
                        // Large sequence discontinuity: drop stale NACK retries
                        pending_nacks.clear();
                    }
                }

                // Check pending NACKs every 15ms for retries (resend if missing packet wasn't received in 25ms)
                if now.duration_since(last_nack_check) >= std::time::Duration::from_millis(15) {
                    last_nack_check = now;
                    let mut to_resend = Vec::new();
                    pending_nacks.retain(|&missing_seq, (last_sent, retries)| {
                        if now.duration_since(*last_sent) >= std::time::Duration::from_millis(25) {
                            if *retries < 3 {
                                to_resend.push(missing_seq);
                                *last_sent = now;
                                *retries += 1;
                                true
                            } else {
                                false // Expire after 3 attempts
                            }
                        } else {
                            true // Waiting for RTT
                        }
                    });

                    for missing_seq in to_resend {
                        let nack_header = PacketHeader {
                            channel: ChannelId::Video,
                            flags: PacketFlags::NACK,
                            sequence: 0,
                            timestamp_us: 0,
                        };
                        let mut nack_pkt = vec![0u8; PacketHeader::SIZE + 2];
                        nack_header.encode(&mut nack_pkt).unwrap();
                        nack_pkt[PacketHeader::SIZE..].copy_from_slice(&missing_seq.to_be_bytes());
                        if let Ok(sealed) = cipher.seal_packet(&nack_pkt) {
                            if socket.send_to(&sealed, host_addr).await.is_ok() {
                                telemetry.nacks_sent.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                }
                
                if expected_video_seq.is_none() {
                    expected_video_seq = Some(seq.wrapping_add(1));
                } else {
                    let expected = expected_video_seq.unwrap();
                    let diff = seq.wrapping_sub(expected) as i16;
                    if diff >= 0 {
                        expected_video_seq = Some(seq.wrapping_add(1));
                    }
                }

                // Feed into reassembler and forward directly to decoder task
                let ready_frames = match reassembler.input_packet(&header, payload) {
                    Ok(f) => f,
                    Err(e) => {
                        tracing::warn!("Invalid video fragment: {}", e);
                        continue;
                    }
                };
                for frame in ready_frames {
                    // Log NAL types for first few frames and keyframes to diagnose SPS/PPS issues
                    if frame.is_keyframe || frame.frame_id < 3 {
                        let nal_types = parse_nal_types(&frame.payload);
                        tracing::info!(
                            "Reassembled frame {} ({} bytes, keyframe={}), NAL types: {:?}",
                            frame.frame_id, frame.payload.len(), frame.is_keyframe, nal_types
                        );
                    }
                    let _ = h264_tx.send(frame.payload).await;
                }

                // If reassembler is waiting for a keyframe, request IDR from host
                // Rate limit to once per 350ms to prevent IDR request storms over Tailscale!
                if reassembler.is_waiting_for_keyframe() {
                    let now = std::time::Instant::now();
                    if now.duration_since(last_idr_request) >= std::time::Duration::from_millis(350) {
                        last_idr_request = now;
                        tracing::warn!("Requesting IDR from host (waiting for keyframe)");
                        let idr_header = PacketHeader {
                            channel: ChannelId::Video,
                            flags: PacketFlags::IDR_REQUEST,
                            sequence: 0,
                            timestamp_us: 0,
                        };
                        let mut idr_pkt = vec![0u8; PacketHeader::SIZE];
                        idr_header.encode(&mut idr_pkt).unwrap();
                        if let Ok(sealed) = cipher.seal_packet(&idr_pkt) {
                            if socket.send_to(&sealed, host_addr).await.is_ok() {
                                telemetry.idrs_requested.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                }
            }
            ChannelId::Audio => {
                // Feed into FEC Decoder
                let ready = audio_fec.input_packet(&header, payload);
                for (_seq, packet_opt) in ready {
                    if let Some(payload) = packet_opt {
                        let _ = game_tx.send(payload).await;
                    } else {
                        // Packet lost irrecoverably, PLC could be triggered here
                    }
                }
            }
            ChannelId::Control => {
                // Feed KCP ACKs back to InputChannel
                let _ = input_channel.input(payload).await;

                // Check for incoming reliable messages from host (e.g. ClipboardSync)
                while let Ok(Some(msg)) = input_channel.recv().await {
                    if let Ok(InputEvent::ClipboardSync(text)) = bincode::deserialize(&msg) {
                        let _ = clip_tx.send(text).await;
                    }
                }
            }
            _ => {}
        }
    }
}

/// Select loop: capture input/mic → serialize → UDP send to host
async fn send_loop(
    socket: Arc<UdpSocket>,
    host_addr: std::net::SocketAddr,
    mut input_rx: mpsc::Receiver<InputEvent>,
    mut mic_rx: mpsc::Receiver<Vec<f32>>,
    input_channel: ts_protocol::input_channel::InputChannel,
    mut udp_rx: mpsc::UnboundedReceiver<(Vec<u8>, std::net::SocketAddr)>,
    mic_muted: Arc<std::sync::atomic::AtomicBool>,
    cipher: Arc<SessionCipher>,
) -> Result<()> {
    use ts_protocol::codec::AudioEncoder;
    let mut encoder = AudioEncoder::new(1, 48_000)?; // Mono mic
    let mut sequence: u16 = 0;
    let mut mic_sample_buf: Vec<f32> = Vec::new();

    tracing::info!("Client send loop started (ChaCha20-Poly1305 AEAD enabled)");

    loop {
        tokio::select! {
            // Outbound KCP packets (Input events wrapped by KCP)
            Some((packet, target)) = udp_rx.recv() => {
                if let Ok(sealed) = cipher.seal_packet(&packet) {
                    let _ = socket.send_to(&sealed, target).await;
                }
            }
            // User input events
            Some(event) = input_rx.recv() => {
                if let Ok(payload) = bincode::serialize(&event) {
                    // Send reliably via KCP!
                    let _ = input_channel.send(&payload).await;
                }
            }
            // Microphone audio (unreliable UDP)
            Some(samples_f32) = mic_rx.recv() => {
                if mic_muted.load(std::sync::atomic::Ordering::Relaxed) {
                    mic_sample_buf.clear();
                    continue;
                }
                mic_sample_buf.extend(samples_f32);
                while mic_sample_buf.len() >= 960 {
                    let chunk: Vec<f32> = mic_sample_buf.drain(..960).collect();
                    let samples_i16: Vec<i16> = chunk.iter()
                        .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
                        .collect();

                    match encoder.encode(&samples_i16) {
                        Ok(opus_packet) => {
                            let timestamp_us = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap()
                                .as_micros() as u32;

                            let header = PacketHeader {
                                channel: ChannelId::Mic,
                                flags: PacketFlags::NONE,
                                sequence,
                                timestamp_us,
                            };

                            let mut packet = vec![0u8; PacketHeader::SIZE + opus_packet.len()];
                            if header.encode(&mut packet).is_ok() {
                                packet[PacketHeader::SIZE..].copy_from_slice(&opus_packet);
                                if let Ok(sealed) = cipher.seal_packet(&packet) {
                                    let _ = socket.send_to(&sealed, host_addr).await;
                                    sequence = sequence.wrapping_add(1);
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!("Mic Opus encode error: {}", e);
                        }
                    }
                }
            }
        }
    }
}

fn load_client_secret(cli_secret: Option<&str>) -> Result<Vec<u8>> {
    if let Some(s) = cli_secret {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.as_bytes().to_vec());
        }
    }
    if let Ok(env_secret) = std::env::var("TURBOSTREAM_SECRET") {
        let trimmed = env_secret.trim().to_string();
        if !trimmed.is_empty() {
            return Ok(trimmed.into_bytes());
        }
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    if let Some(home_dir) = home {
        let secret_path = std::path::PathBuf::from(home_dir)
            .join(".config")
            .join("turbostream")
            .join("secret");
        if secret_path.exists() {
            let content = std::fs::read_to_string(&secret_path)?;
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.as_bytes().to_vec());
            }
        }
    }
    Err(anyhow::anyhow!(
        "Missing authentication secret! Copy the key from host C:\\ProgramData\\TurboStream\\secret.key and either pass --secret <KEY>, set TURBOSTREAM_SECRET, or save it to ~/.config/turbostream/secret"
    ))
}

fn main() -> Result<()> {
    let subscriber = FmtSubscriber::builder().with_max_level(Level::INFO).finish();
    tracing::subscriber::set_global_default(subscriber).expect("setting default subscriber failed");

    let args = Args::parse();

    if !args.stream && args.host.is_none() && args.profile_id.is_none() {
        return gui::run_client_gui();
    }

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run_stream(args))
}

async fn run_stream(args: Args) -> Result<()> {
    info!("=== TurboStream Client v0.3 (Multi-Codec, AEAD, Hot-Swap) ===");

    let client_cfg = load_client_config();
    let profile = args
        .profile_id
        .as_ref()
        .and_then(|pid| client_cfg.hosts.iter().find(|h| &h.id == pid).cloned())
        .or_else(|| {
            args.host.as_ref().and_then(|h_ip| {
                client_cfg
                    .hosts
                    .iter()
                    .find(|p| p.address.eq_ignore_ascii_case(h_ip.trim()))
                    .cloned()
            })
        })
        .or_else(|| {
            if args.host.is_none() {
                client_cfg
                    .selected_host_id
                    .as_ref()
                    .and_then(|sid| client_cfg.hosts.iter().find(|h| &h.id == sid).cloned())
            } else {
                None
            }
        });

    let target_host = args
        .host
        .clone()
        .or_else(|| profile.as_ref().map(|p| p.address.clone()))
        .ok_or_else(|| anyhow::anyhow!("No host specified (pass -H <IP> or use GUI)"))?;

    let target_port = args
        .port
        .or_else(|| profile.as_ref().map(|p| p.port))
        .unwrap_or(9870);
    let fps = args
        .fps
        .or_else(|| profile.as_ref().map(|p| p.fps))
        .unwrap_or(60);
    let bitrate = args
        .bitrate
        .or_else(|| profile.as_ref().map(|p| p.bitrate_mbps))
        .unwrap_or(15);
    let windowed = args.windowed || profile.as_ref().map(|p| p.windowed).unwrap_or(false);
    let client_id = profile.as_ref().and_then(|p| p.client_id.clone());

    let psk = if let Some(ref sec) = args.secret {
        sec.trim().as_bytes().to_vec()
    } else if let Some(ref p) = profile {
        if !p.secret.trim().is_empty() {
            p.secret.trim().as_bytes().to_vec()
        } else {
            load_client_secret(None)?
        }
    } else {
        load_client_secret(None)?
    };

    // Initialize SDL2 early on the main thread so we can detect the client's real monitor resolution & Hz.
    unsafe {
        std::env::set_var("SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS", "0");
        std::env::set_var("SDL_ALLOW_ALT_TAB_WHILE_GRABBED", "0");
        std::env::set_var("SDL_GRAB_KEYBOARD", "1");
    }
    sdl2::hint::set_with_priority("SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS", "0", &sdl2::hint::Hint::Override);
    sdl2::hint::set_with_priority("SDL_ALLOW_ALT_TAB_WHILE_GRABBED", "0", &sdl2::hint::Hint::Override);
    sdl2::hint::set_with_priority("SDL_GRAB_KEYBOARD", "1", &sdl2::hint::Hint::Override);
    sdl2::hint::set("SDL_VIDEO_X11_NET_WM_PING", "0");

    let sdl_context = sdl2::init().map_err(|e| anyhow::anyhow!(e))?;
    let video_subsystem = sdl_context.video().map_err(|e| anyhow::anyhow!(e))?;
    let (screen_w, screen_h, screen_hz) = video_subsystem
        .current_display_mode(0)
        .map(|m| {
            (
                (m.w.max(640)) as u32,
                (m.h.max(480)) as u32,
                (m.refresh_rate.max(30)) as u32,
            )
        })
        .unwrap_or((1920, 1080, 60));
    info!("Client Display Detected: {}x{} @ {}Hz", screen_w, screen_h, screen_hz);

    let caps = probe_client_capabilities();
    info!(
        "Hardware Probe: {} | Tier={:?} | HW={:?} | All={:?}",
        caps.decoder_backend, caps.hardware_tier, caps.hw_codecs, caps.supported_codecs
    );

    let cli_codec = args.codec.as_deref().and_then(|s| match s.to_ascii_lowercase().as_str() {
        "auto" => Some(VideoCodec::Auto),
        "av1" => Some(VideoCodec::Av1),
        "hevc" | "h265" | "h.265" => Some(VideoCodec::Hevc),
        "h264" | "h.264" | "avc" => Some(VideoCodec::H264),
        _ => None,
    });
    let quality_preset = if cli_codec.is_some() || args.fps.is_some() || args.bitrate.is_some() {
        QualityPreset::Custom
    } else {
        profile
            .as_ref()
            .map(|p| p.quality_preset)
            .unwrap_or(QualityPreset::Auto)
    };
    let manual_codec = cli_codec
        .or_else(|| profile.as_ref().map(|p| p.preferred_codec))
        .unwrap_or(VideoCodec::Auto);

    let res_mode = profile
        .as_ref()
        .map(|p| p.resolution_mode)
        .unwrap_or(ResolutionMode::MatchClient);
    let (req_w, req_h, match_resolution) = match res_mode {
        ResolutionMode::MatchClient => (screen_w, screen_h, true),
        ResolutionMode::HostNative => (screen_w, screen_h, false),
        ResolutionMode::Custom => {
            let cw = profile.as_ref().map(|p| p.custom_width).unwrap_or(screen_w).max(640);
            let ch = profile.as_ref().map(|p| p.custom_height).unwrap_or(screen_h).max(480);
            (cw, ch, true)
        }
    };

    let hw_pool = if !caps.hw_codecs.is_empty() {
        &caps.hw_codecs
    } else {
        &caps.supported_codecs
    };
    let (resolved_codec, resolved_fps, resolved_bitrate) = quality_preset.resolve(
        hw_pool,
        req_w,
        req_h,
        screen_hz,
        manual_codec,
        fps,
        bitrate,
    );
    let preferred_codec = if quality_preset == QualityPreset::Auto && cli_codec.is_none() {
        VideoCodec::Auto
    } else {
        resolved_codec
    };

    // 1. Bind UDP socket first with 4MB buffers (prefer 9871, fallback to any free ephemeral port)
    let socket = match ts_protocol::bind_tuned_udp_socket("0.0.0.0", 9871) {
        Ok(s) => Arc::new(s),
        Err(_) => Arc::new(ts_protocol::bind_tuned_udp_socket("0.0.0.0", 0)?),
    };
    let udp_port: u16 = socket.local_addr()?.port();
    info!("Client UDP socket bound to port {}", udp_port);

    // 2. TCP Handshake
    let req = HandshakeRequest {
        magic: HANDSHAKE_MAGIC,
        version: PROTOCOL_VERSION,
        mode: HandshakeMode::Stream,
        client_nonce: [0u8; 32],
        client_id,
        supported_codecs: caps.supported_codecs.clone(),
        hw_codecs: caps.hw_codecs.clone(),
        preferred_codec,
        quality_preset,
        hardware_tier: caps.hardware_tier,
        width: req_w,
        height: req_h,
        refresh_rate: screen_hz,
        match_resolution,
        fps: resolved_fps,
        bitrate: resolved_bitrate,
        udp_port,
    };

    info!("Connecting to host {}:{}...", target_host, target_port);
    let (mut tcp_stream, cipher, negotiated) =
        client_handshake(&target_host, target_port, req, &psk).await?;
    info!(
        "Authenticated! Stream negotiated: {:?} {}x{} (virtual={}) @ {}fps, {}Mbps",
        negotiated.codec,
        negotiated.host_width,
        negotiated.host_height,
        negotiated.using_virtual_display,
        negotiated.fps,
        negotiated.bitrate
    );

    let host_ip = tcp_stream.peer_addr()?.ip();
    let host_udp_addr = std::net::SocketAddr::new(host_ip, target_port + 1);
    let disconnect_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let disconnect_tcp = disconnect_flag.clone();
    let tcp_monitor_handle = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut buf = [0u8; 16];
        loop {
            match tcp_stream.read(&mut buf).await {
                Ok(0) | Err(_) => {
                    tracing::info!("Host TCP connection closed.");
                    disconnect_tcp.store(true, Ordering::SeqCst);
                    break;
                }
                _ => {}
            }
        }
    });

    // 3. Channels
    let (video_tx, mut video_rx) = mpsc::channel::<DecodedFrame>(32);
    let (input_tx, input_rx) = mpsc::channel::<InputEvent>(256);
    let (mic_tx, mic_rx) = mpsc::channel::<Vec<f32>>(64);
    let (game_tx, game_rx) = mpsc::channel::<Vec<u8>>(64);

    // 4. Audio with Live Hot-Swap + Auto-Switch
    let no_mic_initial = args.no_mic || client_cfg.no_mic;
    let audio_sys = AudioSystem::start(
        mic_tx,
        game_rx,
        AudioSettings {
            output_device: client_cfg.output_audio_device.clone(),
            input_device: client_cfg.input_mic_device.clone(),
            auto_switch: client_cfg.auto_switch_audio,
            no_mic: no_mic_initial,
        },
    )
    .ok();
    let audio_ctrl = audio_sys.as_ref().map(|a| a.controller());

    // 5. Setup KCP Input Channel
    let (udp_tx, udp_rx) = mpsc::unbounded_channel::<(Vec<u8>, std::net::SocketAddr)>();
    let input_channel = ts_protocol::input_channel::InputChannel::new(udp_tx, host_udp_addr, 1);

    let (clip_tx, mut clip_rx) = mpsc::channel::<String>(16);
    let (recycle_tx, recycle_rx) = std::sync::mpsc::sync_channel::<(Vec<u8>, Vec<u8>)>(8);

    let mic_muted = Arc::new(std::sync::atomic::AtomicBool::new(no_mic_initial));
    let mic_muted_send = mic_muted.clone();
    let live_target_fps = Arc::new(AtomicU32::new(negotiated.fps));
    let live_bitrate_mbps = Arc::new(AtomicU32::new(negotiated.bitrate));

    // Listen on stdin for live IPC commands from GUI Launcher
    if args.stream {
        let disconnect_ipc = disconnect_flag.clone();
        let mic_muted_ipc = mic_muted.clone();
        let fps_ipc = live_target_fps.clone();
        let bitrate_ipc = live_bitrate_mbps.clone();
        let input_tx_ipc = input_tx.clone();
        let audio_ctrl_ipc = audio_ctrl.clone();
        let mut out_dev = client_cfg.output_audio_device.clone();
        let mut in_dev = client_cfg.input_mic_device.clone();
        let mut cur_no_mic = no_mic_initial;

        std::thread::Builder::new()
            .name("ts-client-live-ipc".into())
            .spawn(move || {
                use std::io::BufRead;
                let stdin = std::io::stdin();
                for line in stdin.lock().lines().map_while(Result::ok) {
                    let Ok(cmd) = serde_json::from_str::<ClientLiveIpc>(&line) else {
                        continue;
                    };
                    match cmd {
                        ClientLiveIpc::SetAudioOutput(dev, auto) => {
                            out_dev = dev;
                            if let Some(ref c) = audio_ctrl_ipc {
                                c.update(out_dev.clone(), in_dev.clone(), auto, cur_no_mic);
                            }
                        }
                        ClientLiveIpc::SetMicInput(dev, auto) => {
                            in_dev = dev;
                            if let Some(ref c) = audio_ctrl_ipc {
                                c.update(out_dev.clone(), in_dev.clone(), auto, cur_no_mic);
                            }
                        }
                        ClientLiveIpc::SetNoMic(nm) => {
                            cur_no_mic = nm;
                            mic_muted_ipc.store(nm, std::sync::atomic::Ordering::Relaxed);
                            if let Some(ref c) = audio_ctrl_ipc {
                                c.set_no_mic(nm);
                            }
                        }
                        ClientLiveIpc::SetHostBitrate(b) => {
                            bitrate_ipc.store(b, Ordering::Relaxed);
                            let _ = input_tx_ipc.blocking_send(InputEvent::StreamControl(
                                HostControlCommand::SetBitrateMbps(b),
                            ));
                        }
                        ClientLiveIpc::SetHostFps(f) => {
                            fps_ipc.store(f, Ordering::Relaxed);
                            let _ = input_tx_ipc.blocking_send(InputEvent::StreamControl(
                                HostControlCommand::SetFps(f),
                            ));
                        }
                        ClientLiveIpc::SetHostDisplay(d) => {
                            let _ = input_tx_ipc.blocking_send(InputEvent::StreamControl(
                                HostControlCommand::SwitchDisplay(d),
                            ));
                        }
                        ClientLiveIpc::Disconnect => {
                            disconnect_ipc.store(true, std::sync::atomic::Ordering::SeqCst);
                            break;
                        }
                    }
                }
            })?;
    }

    // 6. Spawn receive loop
    let socket_clone = socket.clone();
    let input_channel_clone = input_channel.clone();
    let cipher_recv = cipher.clone();
    let force_sw = args.no_vaapi || client_cfg.force_software_decode;
    let neg_codec = negotiated.codec;
    let host_w = negotiated.host_width.max(640);
    let host_h = negotiated.host_height.max(480);
    let telemetry = Arc::new(ClientTelemetryCounters {
        decoder_backend: Mutex::new("Initializing...".into()),
        nacks_sent: AtomicU64::new(0),
        idrs_requested: AtomicU64::new(0),
    });
    let telemetry_recv = telemetry.clone();
    let recv_handle = tokio::spawn(async move {
        if let Err(e) = recv_loop(
            socket_clone,
            video_tx,
            game_tx,
            host_udp_addr,
            input_channel_clone,
            clip_tx,
            recycle_rx,
            cipher_recv,
            neg_codec,
            host_w,
            host_h,
            force_sw,
            telemetry_recv,
        )
        .await
        {
            tracing::error!("Receive loop crashed: {}", e);
        }
    });

    // 7. Spawn input/mic send loop
    let socket_clone = socket.clone();
    let cipher_send = cipher.clone();
    let input_handle = tokio::spawn(async move {
        if let Err(e) = send_loop(
            socket_clone,
            host_udp_addr,
            input_rx,
            mic_rx,
            input_channel,
            udp_rx,
            mic_muted_send,
            cipher_send,
        )
        .await
        {
            tracing::error!("Send loop crashed: {}", e);
        }
    });

    // 8. SDL2 Window (reuses SDL2 context initialized before handshake)
    info!("🚀 Starting SDL2 window...");

    let mut window_builder = video_subsystem.window("TurboStream", host_w.min(1920), host_h.min(1080));
    let window = if windowed {
        window_builder.position_centered().resizable().build()?
    } else {
        window_builder
            .position_centered()
            .resizable()
            .fullscreen_desktop()
            .build()?
    };

    let mut canvas = match window.into_canvas().accelerated().build() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("Accelerated SDL2 renderer unavailable ({}), falling back to software.", e);
            let mut wb = video_subsystem.window("TurboStream", host_w.min(1920), host_h.min(1080));
            let w2 = if windowed {
                wb.position_centered().resizable().build()?
            } else {
                wb.position_centered().resizable().fullscreen_desktop().build()?
            };
            w2.into_canvas().software().build()?
        }
    };
    let texture_creator = canvas.texture_creator();
    let mut texture = texture_creator
        .create_texture_streaming(sdl2::pixels::PixelFormatEnum::NV12, host_w, host_h)
        .map_err(|e| anyhow::anyhow!(e))?;

    let mut event_pump = sdl_context.event_pump().map_err(|e| anyhow::anyhow!(e))?;

    let mut relative_mouse = client_cfg.relative_mouse;
    sdl_context.mouse().set_relative_mouse_mode(relative_mouse);
    let mut keyboard_grab = client_cfg.keyboard_grab;
    canvas.window_mut().set_keyboard_grab(keyboard_grab);

    let clipboard_util = video_subsystem.clipboard();
    let mut last_client_clipboard = clipboard_util.clipboard_text().unwrap_or_default().replace("\r\n", "\n");

    info!("SDL2 ready! Shortcuts:\n  - Ctrl+Alt+Q: Exit stream\n  - Shift+F11: Toggle fullscreen/windowed\n  - Ctrl+Alt+M: Toggle mouse capture\n  - Ctrl+Alt+G: Toggle keyboard grab\n  - Ctrl+Alt+U: Toggle mic mute");

    let mut frames_rendered_window: u64 = 0;
    let mut last_nack_count: u64 = 0;
    let mut last_tele_emit = std::time::Instant::now();

    'running: loop {
        if disconnect_flag.load(std::sync::atomic::Ordering::Relaxed) {
            break 'running;
        }
        // Coalesce high-polling-rate mouse events (1000Hz+ mice) per tick to avoid flooding KCP.
        let mut pending_rel_dx: i32 = 0;
        let mut pending_rel_dy: i32 = 0;
        let mut pending_abs_pos: Option<(f32, f32)> = None;

        // Process SDL2 events → send to host
        for event in event_pump.poll_iter() {
            use sdl2::event::Event;
            use sdl2::keyboard::{Scancode, Mod};

            match event {
                Event::Quit { .. } => break 'running,
                Event::KeyDown { scancode: Some(Scancode::Q), keymod, .. }
                    if keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD) && keymod.intersects(Mod::LALTMOD | Mod::RALTMOD) =>
                {
                    tracing::info!("Exit shortcut pressed (Ctrl+Alt+Q). Closing stream...");
                    // Release modifier keys on host before closing
                    for sc in [Scancode::LCtrl, Scancode::RCtrl, Scancode::LAlt, Scancode::RAlt] {
                        if let Some((vk, scancode, extended)) = map_sdl_scancode_to_win(sc) {
                            let _ = input_tx.send(InputEvent::Key {
                                vk,
                                scancode,
                                pressed: false,
                                extended,
                            }).await;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    break 'running;
                }
                Event::Window { win_event: sdl2::event::WindowEvent::FocusGained, .. } => {
                    if keyboard_grab {
                        canvas.window_mut().set_keyboard_grab(true);
                    }
                }
                Event::Window { win_event: sdl2::event::WindowEvent::FocusLost, .. } => {
                    // Retain modifier states during stream; modifiers are cleanly released on exit or disconnect
                }
                Event::KeyDown { scancode: Some(Scancode::F11), keymod, .. } => {
                    // Shift+F11 or Ctrl+F11: toggle fullscreen
                    if keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD | Mod::LCTRLMOD | Mod::RCTRLMOD) {
                        use sdl2::video::FullscreenType;
                        let win = canvas.window_mut();
                        let is_fs = win.fullscreen_state() != FullscreenType::Off;
                        if is_fs {
                            let _ = win.set_fullscreen(FullscreenType::Off);
                            let _ = win.set_size(1280, 720);
                            win.set_position(sdl2::video::WindowPos::Centered, sdl2::video::WindowPos::Centered);
                        } else {
                            let _ = win.set_fullscreen(FullscreenType::Desktop);
                        }
                        continue;
                    }
                    // Plain F11: send directly to the host PC!
                    if let Some((vk, scancode, extended)) = map_sdl_scancode_to_win(Scancode::F11) {
                        let _ = input_tx.send(InputEvent::Key {
                            vk,
                            scancode,
                            pressed: true,
                            extended,
                        }).await;
                    }
                    continue;
                }
                Event::KeyDown { scancode: Some(Scancode::M), keymod, .. }
                    if keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD) && keymod.intersects(Mod::LALTMOD | Mod::RALTMOD) =>
                {
                    relative_mouse = !relative_mouse;
                    sdl_context.mouse().set_relative_mouse_mode(relative_mouse);
                    tracing::info!("Mouse relative mode: {}", relative_mouse);
                    continue;
                }
                Event::KeyDown { scancode: Some(Scancode::G), keymod, .. }
                    if keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD) && keymod.intersects(Mod::LALTMOD | Mod::RALTMOD) =>
                {
                    keyboard_grab = !keyboard_grab;
                    canvas.window_mut().set_keyboard_grab(keyboard_grab);
                    tracing::info!("Keyboard grab mode: {}", keyboard_grab);
                    continue;
                }
                Event::KeyDown { scancode: Some(Scancode::U), keymod, .. }
                    if keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD) && keymod.intersects(Mod::LALTMOD | Mod::RALTMOD) =>
                {
                    let muted = !mic_muted.load(std::sync::atomic::Ordering::Relaxed);
                    mic_muted.store(muted, std::sync::atomic::Ordering::Relaxed);
                    tracing::info!("Microphone muted: {}", muted);
                    continue;
                }
                Event::MouseMotion { x, y, xrel, yrel, .. } => {
                    if relative_mouse {
                        pending_rel_dx = pending_rel_dx.saturating_add(xrel);
                        pending_rel_dy = pending_rel_dy.saturating_add(yrel);
                    } else {
                        let (win_w, win_h) = canvas.window().size();
                        let norm_x = (x as f32) / (win_w.max(1) as f32);
                        let norm_y = (y as f32) / (win_h.max(1) as f32);
                        pending_abs_pos = Some((norm_x, norm_y));
                    }
                }
                Event::MouseButtonDown { mouse_btn, .. } => {
                    let button = match mouse_btn {
                        sdl2::mouse::MouseButton::Left => 1,
                        sdl2::mouse::MouseButton::Middle => 2,
                        sdl2::mouse::MouseButton::Right => 3,
                        _ => continue,
                    };
                    let _ = input_tx.send(InputEvent::MouseButton { button, pressed: true }).await;
                }
                Event::MouseButtonUp { mouse_btn, .. } => {
                    let button = match mouse_btn {
                        sdl2::mouse::MouseButton::Left => 1,
                        sdl2::mouse::MouseButton::Middle => 2,
                        sdl2::mouse::MouseButton::Right => 3,
                        _ => continue,
                    };
                    let _ = input_tx.send(InputEvent::MouseButton { button, pressed: false }).await;
                }
                Event::MouseWheel { x, y, .. } => {
                    let _ = input_tx.send(InputEvent::MouseWheel { dx: x, dy: y * 120 }).await;
                }
                Event::KeyDown { scancode: Some(sc), .. } => {
                    if let Some((vk, scancode, extended)) = map_sdl_scancode_to_win(sc) {
                        let _ = input_tx.send(InputEvent::Key {
                            vk,
                            scancode,
                            pressed: true,
                            extended,
                        }).await;
                    }
                }
                Event::KeyUp { scancode: Some(sc), .. } => {
                    if let Some((vk, scancode, extended)) = map_sdl_scancode_to_win(sc) {
                        let _ = input_tx.send(InputEvent::Key {
                            vk,
                            scancode,
                            pressed: false,
                            extended,
                        }).await;
                    }
                }
                Event::ClipboardUpdate { .. } => {
                    if let Ok(text) = clipboard_util.clipboard_text() {
                        if !text.is_empty() && text.len() <= 65536 {
                            let normalized = text.replace("\r\n", "\n");
                            if normalized != last_client_clipboard {
                                last_client_clipboard = normalized.clone();
                                let _ = input_tx.send(InputEvent::ClipboardSync(normalized)).await;
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        // Flush coalesced mouse motion once per event-loop iteration.
        if pending_rel_dx != 0 || pending_rel_dy != 0 {
            let _ = input_tx.send(InputEvent::MouseMove {
                dx: pending_rel_dx,
                dy: pending_rel_dy,
            }).await;
        }
        if let Some((nx, ny)) = pending_abs_pos {
            let _ = input_tx.send(InputEvent::MouseAbsolute { x: nx, y: ny }).await;
        }

        // Apply clipboard received from host
        while let Ok(text) = clip_rx.try_recv() {
            let normalized = text.replace("\r\n", "\n");
            if normalized != last_client_clipboard {
                last_client_clipboard = normalized.clone();
                let _ = clipboard_util.set_clipboard_text(&normalized);
            }
        }

        // Render frames in FIFO order to preserve butter-smooth frame pacing.
        // Only drain/fast-forward if client fell behind by > 3 frames (> 50ms latency).
        let mut frame_to_render = video_rx.try_recv().ok();
        if video_rx.len() > 3 {
            while let Ok(newer) = video_rx.try_recv() {
                if let Some(DecodedFrame::Nv12 { y_data, uv_data, .. }) = frame_to_render {
                    let _ = recycle_tx.try_send((y_data, uv_data));
                }
                frame_to_render = Some(newer);
            }
        }

        if let Some(frame) = frame_to_render {
            match frame {
                DecodedFrame::Nv12 { y_data, y_pitch, uv_data, uv_pitch, width, height } => {
                    let q = texture.query();
                    if q.width != width || q.height != height || q.format != sdl2::pixels::PixelFormatEnum::NV12 {
                        tracing::info!("Texture format/resolution changed to NV12 {}x{}", width, height);
                        match texture_creator.create_texture_streaming(sdl2::pixels::PixelFormatEnum::NV12, width, height) {
                            Ok(t) => {
                                texture = t;
                                let _ = canvas.set_logical_size(width, height);
                            }
                            Err(e) => {
                                tracing::warn!("Failed to recreate NV12 texture: {}", e);
                                let _ = recycle_tx.try_send((y_data, uv_data));
                                continue;
                            }
                        }
                    }

                    unsafe {
                        let ret = sdl2::sys::SDL_UpdateNVTexture(
                            texture.raw(),
                            std::ptr::null(),
                            y_data.as_ptr(),
                            y_pitch as i32,
                            uv_data.as_ptr(),
                            uv_pitch as i32,
                        );
                        if ret != 0 {
                            tracing::warn!("SDL_UpdateNVTexture failed: {}", ret);
                        }
                    }

                    // Recycle buffers for decoder thread to eliminate heap allocation & mmap churn
                    let _ = recycle_tx.try_send((y_data, uv_data));
                }
                DecodedFrame::I420 { y_data, y_pitch, u_data, u_pitch, v_data, v_pitch, width, height } => {
                    let q = texture.query();
                    if q.width != width || q.height != height || q.format != sdl2::pixels::PixelFormatEnum::IYUV {
                        tracing::info!("Texture format/resolution changed to IYUV {}x{}", width, height);
                        match texture_creator.create_texture_streaming(sdl2::pixels::PixelFormatEnum::IYUV, width, height) {
                            Ok(t) => {
                                texture = t;
                                let _ = canvas.set_logical_size(width, height);
                            }
                            Err(e) => {
                                tracing::warn!("Failed to recreate IYUV texture: {}", e);
                                continue;
                            }
                        }
                    }

                    if let Err(e) = texture.update_yuv(
                        None,
                        &y_data, y_pitch,
                        &u_data, u_pitch,
                        &v_data, v_pitch,
                    ) {
                        tracing::warn!("SDL2 update_yuv failed: {}", e);
                        continue;
                    }
                }
            }

            canvas.clear();
            let _ = canvas.copy(&texture, None, None);
            canvas.present();
            frames_rendered_window += 1;
        } else {
            // No frame ready yet: 1ms sleep to yield CPU and poll inputs responsively
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        let tele_elapsed = last_tele_emit.elapsed();
        if args.stream && tele_elapsed >= std::time::Duration::from_secs(1) {
            let secs = tele_elapsed.as_secs_f64().max(0.1);
            let nacks_now = telemetry.nacks_sent.load(Ordering::Relaxed);
            let idrs_now = telemetry.idrs_requested.load(Ordering::Relaxed);
            let tele = ClientLiveTelemetry {
                codec: negotiated.codec.as_str().to_string(),
                width: host_w,
                height: host_h,
                using_virtual_display: negotiated.using_virtual_display,
                target_fps: live_target_fps.load(Ordering::Relaxed),
                actual_fps: (frames_rendered_window as f64 / secs).round() as u32,
                bitrate_mbps: live_bitrate_mbps.load(Ordering::Relaxed),
                decoder_backend: telemetry.decoder_backend.lock().unwrap().clone(),
                nacks_per_sec: ((nacks_now.saturating_sub(last_nack_count)) as f64 / secs).round() as u32,
                idrs_total: idrs_now,
            };
            if let Ok(json) = serde_json::to_string(&tele) {
                println!("TS_TELEMETRY:{}", json);
            }
            frames_rendered_window = 0;
            last_nack_count = nacks_now;
            last_tele_emit = std::time::Instant::now();
        }
    }

    info!("Shutting down...");
    tcp_monitor_handle.abort();
    recv_handle.abort();
    input_handle.abort();

    Ok(())
}

/// Parse Annex B H.264 bitstream and return a list of NAL unit type names.
fn parse_nal_types(data: &[u8]) -> Vec<&'static str> {
    let mut types = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        let (found, skip) = if i + 4 <= data.len() && data[i] == 0 && data[i+1] == 0 && data[i+2] == 0 && data[i+3] == 1 {
            (true, 4)
        } else if i + 3 <= data.len() && data[i] == 0 && data[i+1] == 0 && data[i+2] == 1 {
            (true, 3)
        } else {
            (false, 1)
        };

        if found && i + skip < data.len() {
            let nal_byte = data[i + skip];
            let nal_type = nal_byte & 0x1F;
            let name = match nal_type {
                1 => "non-IDR",
                5 => "IDR",
                6 => "SEI",
                7 => "SPS",
                8 => "PPS",
                9 => "AUD",
                _ => "other",
            };
            types.push(name);
            i += skip + 1;
        } else {
            i += skip;
        }
    }
    types
}
