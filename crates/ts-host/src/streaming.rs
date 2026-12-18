use anyhow::Result;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use ts_protocol::video_channel::packetize_video_frame;
use ts_protocol::{
    ChannelId, HostControlCommand, InputEvent, PacketFlags, PacketHeader, QualityPreset,
    SessionCipher, VideoCodec,
};

use crate::audio::HostAudioController;
use crate::input;
use crate::video::capture::{
    attach_to_input_desktop, draw_cursor_on_bgra, is_cursor_showing, CaptureSession,
};
use crate::video::create_video_encoder;

const MTU_SIZE: usize = 1176;

struct StopOnDrop(Arc<AtomicBool>);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Debug, Clone)]
pub struct LiveVideoConfig {
    pub display_index: u32,
    pub fps: u32,
    pub bitrate_mbps: u32,
    pub codec: VideoCodec,
    pub preset: QualityPreset,
}

#[derive(Debug, Default)]
pub struct HostStreamTelemetry {
    pub frames_sent: AtomicU64,
    pub idrs_sent: AtomicU64,
    pub nacks_served: AtomicU64,
}

#[derive(Clone)]
pub struct HostStreamController {
    pub video_cfg: Arc<Mutex<LiveVideoConfig>>,
    pub video_gen: Arc<AtomicU64>,
    pub force_idr: Arc<AtomicBool>,
    pub audio: Option<HostAudioController>,
    pub telemetry: Arc<HostStreamTelemetry>,
    pub max_fps: u32,
    pub max_bitrate_mbps: u32,
}

impl HostStreamController {
    pub fn set_display(&self, idx: u32) {
        self.video_cfg.lock().unwrap().display_index = idx;
        self.video_gen.fetch_add(1, Ordering::SeqCst);
    }

    pub fn set_bitrate(&self, mbps: u32) {
        let cap = self
            .max_bitrate_mbps
            .clamp(ts_protocol::MIN_BITRATE_MBPS, ts_protocol::MAX_BITRATE_MBPS);
        self.video_cfg.lock().unwrap().bitrate_mbps =
            mbps.clamp(ts_protocol::MIN_BITRATE_MBPS, cap);
        self.video_gen.fetch_add(1, Ordering::SeqCst);
    }

    pub fn set_fps(&self, fps: u32) {
        let cap = self.max_fps.clamp(ts_protocol::MIN_FPS, ts_protocol::MAX_FPS);
        self.video_cfg.lock().unwrap().fps = fps.clamp(ts_protocol::MIN_FPS, cap);
        self.video_gen.fetch_add(1, Ordering::SeqCst);
    }

    pub fn force_keyframe(&self) {
        self.force_idr.store(true, Ordering::Relaxed);
    }
}

/// Video capture → encode (NVENC/MFT) → packetize → AEAD seal → UDP send loop.
pub async fn video_send_loop_with_cipher(
    socket: Arc<UdpSocket>,
    client_addr: std::net::SocketAddr,
    capture: CaptureSession,
    controller: HostStreamController,
    history: Arc<std::sync::RwLock<Vec<Option<Arc<Vec<u8>>>>>>,
    cipher: Arc<SessionCipher>,
) -> Result<()> {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let _stop_guard = StopOnDrop(stop_flag.clone());

    let (batch_tx, mut batch_rx) = mpsc::channel::<Vec<(u16, Arc<Vec<u8>>)>>(32);
    let cipher_cap = cipher.clone();
    let ctrl_cap = controller.clone();

    std::thread::Builder::new()
        .name("ts-video-capture".into())
        .spawn(move || {
            attach_to_input_desktop();

            let mut cur_cfg = ctrl_cap.video_cfg.lock().unwrap().clone();
            let mut last_gen = ctrl_cap.video_gen.load(Ordering::SeqCst);

            let mut width = capture.width();
            let mut height = capture.height();
            let mut encoder = match create_video_encoder(
                width,
                height,
                cur_cfg.fps,
                cur_cfg.bitrate_mbps,
                cur_cfg.codec,
                cur_cfg.preset,
            ) {
                Ok(e) => e,
                Err(e) => {
                    tracing::error!("Failed to initialize any video encoder: {}", e);
                    return;
                }
            };

            let mut frame_interval = Duration::from_micros(1_000_000 / cur_cfg.fps.max(1) as u64);
            let mut next_frame_deadline = Instant::now() + frame_interval;
            let mut frame_id: u32 = 0;
            let mut sequence: u16 = 0;

            let mut buf_size = (width * height * 4) as usize;
            let mut desktop_buffer = vec![0u8; buf_size];
            let mut render_buffer = vec![0u8; buf_size];
            let mut has_desktop_frame = false;
            let mut consecutive_dxgi_errors: u32 = 0;
            let mut idr_retry_budget: u8 = 0;
            let mut capture_opt: Option<CaptureSession> = Some(capture);

            tracing::info!(
                "Video capture started @ {}fps ({}x{}, {}, {:?})",
                cur_cfg.fps,
                width,
                height,
                encoder.backend_name(),
                encoder.codec()
            );

            std::thread::sleep(Duration::from_millis(200));

            while !stop_flag.load(Ordering::Relaxed) {
                // Check for live config hot-swap (display, bitrate, fps, codec)
                let new_gen = ctrl_cap.video_gen.load(Ordering::SeqCst);
                if new_gen != last_gen {
                    let next_cfg = ctrl_cap.video_cfg.lock().unwrap().clone();
                    let display_changed = next_cfg.display_index != cur_cfg.display_index;
                    let codec_changed = next_cfg.codec != cur_cfg.codec;
                    let rate_changed = next_cfg.bitrate_mbps != cur_cfg.bitrate_mbps
                        || next_cfg.fps != cur_cfg.fps;

                    let mut need_recreate = codec_changed;

                    if display_changed {
                        if let Ok(new_cap) = CaptureSession::new(next_cfg.display_index) {
                            if new_cap.width() != width || new_cap.height() != height {
                                width = new_cap.width();
                                height = new_cap.height();
                                buf_size = (width * height * 4) as usize;
                                desktop_buffer.resize(buf_size, 0);
                                render_buffer.resize(buf_size, 0);
                                need_recreate = true;
                            }
                            has_desktop_frame = false;
                            capture_opt = Some(new_cap);
                        }
                    }

                    if rate_changed {
                        frame_interval = Duration::from_micros(1_000_000 / next_cfg.fps.max(1) as u64);
                        next_frame_deadline = Instant::now() + frame_interval;
                        if !need_recreate {
                            // Prefer zero-stutter in-place NVENC reconfigure before falling back to full recreate.
                            if !encoder.try_reconfigure(next_cfg.fps, next_cfg.bitrate_mbps) {
                                need_recreate = true;
                            }
                        }
                    }

                    if need_recreate {
                        if let Ok(new_enc) = create_video_encoder(
                            width,
                            height,
                            next_cfg.fps,
                            next_cfg.bitrate_mbps,
                            next_cfg.codec,
                            next_cfg.preset,
                        ) {
                            encoder = new_enc;
                            ctrl_cap.force_idr.store(true, Ordering::Relaxed);
                            tracing::info!(
                                "Hot-swapped encoder: {}x{} @ {}fps, {}Mbps ({:?})",
                                width,
                                height,
                                next_cfg.fps,
                                next_cfg.bitrate_mbps,
                                encoder.codec()
                            );
                        }
                    }

                    cur_cfg = next_cfg;
                    last_gen = new_gen;
                }

                let timeout = if has_desktop_frame { 8 } else { 200 };

                if let Some(ref mut cap) = capture_opt {
                    match cap.capture_frame_to_bgra(timeout, &mut desktop_buffer) {
                        Ok(true) => {
                            has_desktop_frame = true;
                            consecutive_dxgi_errors = 0;
                        }
                        Ok(false) => {
                            consecutive_dxgi_errors = 0;
                        }
                        Err(e) => {
                            consecutive_dxgi_errors += 1;
                            if consecutive_dxgi_errors <= 3 || consecutive_dxgi_errors % 20 == 0 {
                                tracing::warn!("DXGI capture invalidated ({}): {}", consecutive_dxgi_errors, e);
                            }
                            capture_opt = None;
                        }
                    }
                }

                if capture_opt.is_none() {
                    consecutive_dxgi_errors += 1;
                    let backoff_ms = (100 * consecutive_dxgi_errors.min(10)).max(100) as u64;
                    std::thread::sleep(Duration::from_millis(backoff_ms));
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }

                    match CaptureSession::new(cur_cfg.display_index) {
                        Ok(new_capture) => {
                            tracing::info!("DXGI capture session restored!");
                            if new_capture.width() != width || new_capture.height() != height {
                                width = new_capture.width();
                                height = new_capture.height();
                                buf_size = (width * height * 4) as usize;
                                desktop_buffer.resize(buf_size, 0);
                                render_buffer.resize(buf_size, 0);
                                has_desktop_frame = false;
                                if let Ok(new_enc) = create_video_encoder(
                                    width,
                                    height,
                                    cur_cfg.fps,
                                    cur_cfg.bitrate_mbps,
                                    cur_cfg.codec,
                                    cur_cfg.preset,
                                ) {
                                    encoder = new_enc;
                                }
                            }
                            capture_opt = Some(new_capture);
                            consecutive_dxgi_errors = 0;
                            ctrl_cap.force_idr.store(true, Ordering::Relaxed);
                        }
                        Err(_) => continue,
                    }
                }

                if has_desktop_frame {
                    let cursor_visible = is_cursor_showing();
                    let frame_to_encode: &[u8] = if cursor_visible {
                        if render_buffer.len() != desktop_buffer.len() {
                            render_buffer.resize(desktop_buffer.len(), 0);
                        }
                        render_buffer.copy_from_slice(&desktop_buffer);
                        draw_cursor_on_bgra(&mut render_buffer, width, height);
                        &render_buffer
                    } else {
                        &desktop_buffer
                    };

                    let timestamp_us = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_micros() as u32;

                    let client_requested_idr = ctrl_cap.force_idr.swap(false, Ordering::Relaxed);
                    let is_keyframe = frame_id == 0 || client_requested_idr;

                    match encoder.encode_frame_bgra(frame_to_encode, is_keyframe) {
                        Ok(encoded) => {
                            if is_keyframe && !encoded.is_keyframe {
                                if idr_retry_budget < 2 {
                                    idr_retry_budget += 1;
                                    ctrl_cap.force_idr.store(true, Ordering::Relaxed);
                                }
                            } else {
                                idr_retry_budget = 0;
                            }

                            if !encoded.data.is_empty() {
                                let packets = packetize_video_frame(
                                    frame_id,
                                    timestamp_us,
                                    encoded.is_keyframe,
                                    &encoded.data,
                                    MTU_SIZE,
                                );

                                let mut sealed_batch = Vec::with_capacity(packets.len());
                                for mut pkt in packets {
                                    let seq = sequence;
                                    pkt[2..4].copy_from_slice(&seq.to_be_bytes());
                                    sequence = sequence.wrapping_add(1);
                                    if let Ok(sealed) = cipher_cap.seal_packet(&pkt) {
                                        sealed_batch.push((seq, Arc::new(sealed)));
                                    }
                                }

                                if batch_tx.blocking_send(sealed_batch).is_err() {
                                    break;
                                }
                                ctrl_cap.telemetry.frames_sent.fetch_add(1, Ordering::Relaxed);
                                if encoded.is_keyframe {
                                    ctrl_cap.telemetry.idrs_sent.fetch_add(1, Ordering::Relaxed);
                                }
                                frame_id += 1;
                            }
                        }
                        Err(e) => {
                            tracing::error!("Encoder error ({}). Reinitializing...", e);
                            std::thread::sleep(Duration::from_millis(200));
                            if let Ok(new_enc) = create_video_encoder(
                                width,
                                height,
                                cur_cfg.fps,
                                cur_cfg.bitrate_mbps,
                                cur_cfg.codec,
                                cur_cfg.preset,
                            ) {
                                encoder = new_enc;
                                ctrl_cap.force_idr.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                }

                // Drift-free monotonic frame pacing (prevents periodic beat stutter at 60/120/144Hz).
                let now = Instant::now();
                if next_frame_deadline > now {
                    let rem = next_frame_deadline - now;
                    if rem > Duration::from_millis(2) {
                        std::thread::sleep(rem - Duration::from_millis(1));
                    }
                    while Instant::now() < next_frame_deadline {
                        std::thread::yield_now();
                    }
                    next_frame_deadline += frame_interval;
                } else if now - next_frame_deadline > frame_interval * 2 {
                    next_frame_deadline = now + frame_interval;
                } else {
                    next_frame_deadline += frame_interval;
                }
            }
        })?;

    while let Some(sealed_batch) = batch_rx.recv().await {
        let num_packets = sealed_batch.len();
        {
            let mut h = history.write().unwrap();
            for (seq, sealed_pkt) in &sealed_batch {
                h[(*seq as usize) % 4096] = Some(Arc::clone(sealed_pkt));
            }
        }
        for (i, (_seq, sealed_pkt)) in sealed_batch.into_iter().enumerate() {
            if let Err(e) = socket.send_to(&sealed_pkt, client_addr).await {
                tracing::warn!("UDP send error: {}", e);
            }

            // Pace large frame bursts (especially IDRs) without throttling 100+ Mbps streams
            // (Windows 1ms timer resolution: 16 * 1176B / 1ms ≈ 150 Mbps effective pacing ceiling).
            if num_packets > 24 && (i + 1) % 16 == 0 {
                tokio::time::sleep(Duration::from_micros(250)).await;
            }
        }
    }

    Ok(())
}

/// Audio capture → Opus encode → AEAD seal → UDP send loop
pub async fn audio_send_loop(
    socket: Arc<UdpSocket>,
    client_addr: std::net::SocketAddr,
    audio_rx: mpsc::Receiver<Vec<f32>>,
    cipher: Arc<SessionCipher>,
) -> Result<()> {
    use ts_protocol::audio_channel::AudioFecEncoder;
    use ts_protocol::codec::AudioEncoder;

    let mut encoder = AudioEncoder::new(2, 128_000)?;
    let mut fec_encoder = AudioFecEncoder::new();
    let mut sequence: u16 = 0;
    let mut audio_rx = audio_rx;
    let mut sample_buffer = Vec::new();
    let frame_size = 1920;

    tracing::info!("Audio send loop started");

    while let Some(mut samples_f32) = audio_rx.recv().await {
        sample_buffer.append(&mut samples_f32);

        while sample_buffer.len() >= frame_size {
            let frame_f32: Vec<f32> = sample_buffer.drain(..frame_size).collect();
            let samples_i16: Vec<i16> = frame_f32
                .iter()
                .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
                .collect();

            let opus_packet = encoder.encode(&samples_i16)?;
            let timestamp_us = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_micros() as u32;

            let header = PacketHeader {
                channel: ChannelId::Audio,
                flags: PacketFlags::NONE,
                sequence,
                timestamp_us,
            };

            let mut packet = vec![0u8; PacketHeader::SIZE + opus_packet.len()];
            header.encode(&mut packet)?;
            packet[PacketHeader::SIZE..].copy_from_slice(&opus_packet);

            let sealed = cipher.seal_packet(&packet)?;
            socket.send_to(&sealed, client_addr).await?;

            if let Some((parity_payload, group_start_seq)) = fec_encoder.input(&opus_packet, sequence) {
                let fec_header = PacketHeader {
                    channel: ChannelId::Audio,
                    flags: PacketFlags::FEC_PARITY,
                    sequence: group_start_seq,
                    timestamp_us,
                };
                let mut fec_packet = vec![0u8; PacketHeader::SIZE + parity_payload.len()];
                fec_header.encode(&mut fec_packet)?;
                fec_packet[PacketHeader::SIZE..].copy_from_slice(&parity_payload);
                let sealed_fec = cipher.seal_packet(&fec_packet)?;
                socket.send_to(&sealed_fec, client_addr).await?;
            }

            sequence = sequence.wrapping_add(1);
        }
    }

    Ok(())
}

/// UDP recv loop: verifies source IP, decrypts & authenticates via AEAD,
/// demuxes channels, handles live StreamControl commands, and injects input.
pub async fn recv_loop(
    socket: Arc<UdpSocket>,
    client_addr: std::net::SocketAddr,
    mic_tx: mpsc::Sender<Vec<u8>>,
    input_channel: ts_protocol::input_channel::InputChannel,
    mut udp_rx: mpsc::UnboundedReceiver<(Vec<u8>, std::net::SocketAddr)>,
    history: Arc<std::sync::RwLock<Vec<Option<Arc<Vec<u8>>>>>>,
    controller: HostStreamController,
    cipher: Arc<SessionCipher>,
) -> Result<()> {
    let mut buf = [0u8; 4096];
    let input_worker_tx = input::spawn_input_worker();
    let mut last_client_idr = Instant::now() - Duration::from_secs(5);

    let input_channel_clip = input_channel.clone();
    let _clip_handle = AbortOnDrop(tokio::spawn(async move {
        loop {
            tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
            if let Ok(Some(text)) = input::get_clipboard_text() {
                if !text.is_empty() && text.len() <= 65536 {
                    let event = InputEvent::ClipboardSync(text);
                    if let Ok(payload) = bincode::serialize(&event) {
                        let _ = input_channel_clip.send(&payload).await;
                    }
                }
            }
        }
    }));

    tracing::info!("Host receive loop started (authenticated UDP from {})", client_addr.ip());

    loop {
        tokio::select! {
            Some((packet, target)) = udp_rx.recv() => {
                if let Ok(sealed) = cipher.seal_packet(&packet) {
                    let _ = socket.send_to(&sealed, target).await;
                }
            }
            result = socket.recv_from(&mut buf) => {
                let (len, addr) = match result {
                    Ok(v) => v,
                    Err(e) => {
                        if e.raw_os_error() == Some(10054) {
                            continue;
                        }
                        return Err(e.into());
                    }
                };

                if addr.ip() != client_addr.ip() {
                    continue;
                }

                let (header, payload) = match cipher.open_packet(&buf[..len]) {
                    Ok(v) => v,
                    Err(_) => continue,
                };

                match header.channel {
                    ChannelId::Control => {
                        let _ = input_channel.input(&payload).await;

                        while let Ok(Some(msg)) = input_channel.recv().await {
                            if let Ok(event) = bincode::deserialize::<InputEvent>(&msg) {
                                match event {
                                    InputEvent::StreamControl(cmd) => match cmd {
                                        HostControlCommand::SetBitrateMbps(mbps) => controller.set_bitrate(mbps),
                                        HostControlCommand::SetFps(fps) => controller.set_fps(fps),
                                        HostControlCommand::SwitchDisplay(idx) => controller.set_display(idx),
                                        HostControlCommand::SwitchAudioDevice(dev) => {
                                            if let Some(ref a) = controller.audio {
                                                a.set_audio_device(dev);
                                            }
                                        }
                                        HostControlCommand::SwitchMicDevice(dev) => {
                                            if let Some(ref a) = controller.audio {
                                                a.set_mic_device(dev);
                                            }
                                        }
                                        HostControlCommand::ForceKeyframe => controller.force_keyframe(),
                                    },
                                    other => {
                                        let _ = input_worker_tx.try_send(other);
                                    }
                                }
                            }
                        }
                    }
                    ChannelId::Mic => {
                        let _ = mic_tx.try_send(payload);
                    }
                    ChannelId::Video => {
                        if header.flags.contains(PacketFlags::IDR_REQUEST)
                            && last_client_idr.elapsed() >= Duration::from_millis(300)
                        {
                            last_client_idr = Instant::now();
                            tracing::info!("Client requested IDR frame");
                            controller.force_keyframe();
                        }
                        if header.flags.contains(PacketFlags::NACK) && payload.len() == 2 {
                            let missing_seq = u16::from_be_bytes([payload[0], payload[1]]);
                            let pkt_opt = {
                                let h = history.read().unwrap();
                                h[(missing_seq as usize) % 4096].clone()
                            };
                            if let Some(pkt) = pkt_opt {
                                if pkt.len() >= 4 {
                                    let pkt_seq = u16::from_be_bytes([pkt[2], pkt[3]]);
                                    if pkt_seq == missing_seq {
                                        if socket.send_to(&pkt, client_addr).await.is_ok() {
                                            controller.telemetry.nacks_served.fetch_add(1, Ordering::Relaxed);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}
