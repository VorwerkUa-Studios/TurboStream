#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

pub mod audio;
pub mod gui;
pub mod input;
pub mod ipc;
pub mod service;
pub mod streaming;
pub mod video;

use crate::audio::{enumerate_host_audio_devices, AudioSystem};
use crate::ipc::{
    create_restricted_pipe_server, read_ipc, write_ipc, ActiveClientInfo, DisplayEntry,
    HostRuntimeStatus, IpcRequest, IpcResponse,
};
use crate::streaming::{
    audio_send_loop, recv_loop, video_send_loop_with_cipher, HostStreamController, LiveVideoConfig,
};
use crate::video::capture::{list_displays, CaptureSession};
use crate::video::virtual_display::{is_sudovda_available, prepare_session_display, ActiveDisplayGuard};
use crate::video::HostVideoCapabilities;
use anyhow::Result;
use clap::Parser;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Notify};
use tracing::{info, Level};
use tracing_subscriber::FmtSubscriber;
use ts_protocol::{
    generate_secret_token, host_handshake, ActivePairingPin, HandshakeRequest, HostAuthProvider,
    HostConfig, HostHandshakeOutcome, PairedClientRecord, QualityPreset, StreamNegotiation,
    VideoCodec, load_host_config, save_host_config,
};

const SECRET_DIR: &str = r"C:\ProgramData\TurboStream";
const SECRET_FILE: &str = r"C:\ProgramData\TurboStream\secret.key";

#[derive(Parser, Debug, Clone)]
#[command(author, version, about, long_about = None)]
struct Args {
    #[arg(short, long)]
    port: Option<u16>,
    #[arg(short, long)]
    bitrate: Option<u32>,
    #[arg(short, long)]
    fps: Option<u32>,
    /// IP address to bind TCP/UDP listeners (e.g. Tailscale IP or 0.0.0.0)
    #[arg(long)]
    bind: Option<String>,
    /// Shared secret key override
    #[arg(long)]
    secret: Option<String>,
    /// Custom game audio output device filter
    #[arg(long)]
    audio_device: Option<String>,
    /// Custom microphone output device filter (defaults to "CABLE Input")
    #[arg(long)]
    mic_device: Option<String>,
    /// Disable microphone forwarding from client to host
    #[arg(long, default_value_t = false)]
    no_mic: bool,
    /// Run host server directly in console/background without GUI window
    #[arg(long, default_value_t = false)]
    headless: bool,
    /// Register TurboStream Host as a Windows SYSTEM service for autostart + UAC interaction
    #[arg(long)]
    install_autostart: bool,
    /// Register the service pointing to the current executable path (used by NSIS custom install dirs)
    #[arg(long)]
    in_place: bool,
    /// Unregister TurboStream Host service and autostart
    #[arg(long)]
    uninstall_autostart: bool,
    /// Internal: Run as Windows Service Control Manager wrapper
    #[arg(long, hide = true)]
    service: bool,
    /// Internal: Run as Session-1 SYSTEM worker spawned by service
    #[arg(long, hide = true)]
    worker: bool,
    /// Internal: Apply a TOML host config file as Administrator when service is offline
    #[arg(long, hide = true)]
    apply_config: Option<String>,
}

fn main() -> Result<()> {
    let subscriber = FmtSubscriber::builder().with_max_level(Level::INFO).finish();
    tracing::subscriber::set_global_default(subscriber).expect("setting default subscriber failed");

    let args = Args::parse();

    if args.service {
        let mut worker_args = Vec::new();
        if let Some(p) = args.port {
            worker_args.extend(["--port".into(), p.to_string()]);
        }
        if let Some(b) = args.bitrate {
            worker_args.extend(["--bitrate".into(), b.to_string()]);
        }
        if let Some(f) = args.fps {
            worker_args.extend(["--fps".into(), f.to_string()]);
        }
        if let Some(ref bind) = args.bind {
            worker_args.extend(["--bind".into(), bind.clone()]);
        }
        if let Some(ref s) = args.secret {
            worker_args.extend(["--secret".into(), s.clone()]);
        }
        if let Some(ref a) = args.audio_device {
            worker_args.extend(["--audio-device".into(), a.clone()]);
        }
        if let Some(ref m) = args.mic_device {
            worker_args.extend(["--mic-device".into(), m.clone()]);
        }
        if args.no_mic {
            worker_args.push("--no-mic".into());
        }
        return service::run_service_dispatcher(worker_args);
    }

    if args.install_autostart {
        return install_autostart(&args);
    }

    if args.uninstall_autostart {
        return uninstall_autostart();
    }

    if let Some(ref cfg_path) = args.apply_config {
        let raw = std::fs::read_to_string(cfg_path)?;
        let mut parsed: HostConfig = toml::from_str(&raw)?;
        let existing = load_host_config();
        parsed.paired_clients = existing.paired_clients;
        save_host_config(&parsed)?;
        let _ = std::fs::remove_file(cfg_path);
        return Ok(());
    }

    if !args.worker && !args.headless {
        return gui::run_host_gui();
    }

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async_main(args))
}

struct SharedHostState {
    config: Mutex<HostConfig>,
    master_secret: Mutex<Vec<u8>>,
    active_pin: Mutex<Option<ActivePairingPin>>,
    active_client: Mutex<Option<ActiveClientInfo>>,
    active_client_id: Mutex<Option<String>>,
    disconnect_notify: Notify,
    live_controller: Mutex<Option<HostStreamController>>,
    active_display: Mutex<Option<ActiveDisplayGuard>>,
    video_caps: HostVideoCapabilities,
    cached_devices: Mutex<(Instant, Vec<DisplayEntry>, Vec<String>)>,
    last_telemetry_sample: Mutex<(Instant, u64, u64)>,
}

/// Select the negotiated stream codec.
/// Priority:
/// 1. Client's explicit codec choice (when not Auto) if supported by host.
/// 2. LegacyLowSpec preset prefers H.264.
/// 3. Host explicit preference if present in client's hardware-decoded codecs.
/// 4. Intersection of host codecs and client hardware-decoded codecs (AV1 > HEVC > H.264).
/// 5. Fallback to common supported codecs, then H.264.
fn select_negotiated_codec(
    host_codecs: &[VideoCodec],
    host_pref: VideoCodec,
    host_preset: QualityPreset,
    req: &HandshakeRequest,
) -> VideoCodec {
    let client_hw = if !req.hw_codecs.is_empty() {
        req.hw_codecs.as_slice()
    } else {
        req.supported_codecs.as_slice()
    };

    if req.preferred_codec != VideoCodec::Auto
        && host_codecs.contains(&req.preferred_codec)
        && (req.supported_codecs.is_empty() || req.supported_codecs.contains(&req.preferred_codec))
    {
        return req.preferred_codec;
    }

    if (req.quality_preset == QualityPreset::LegacyLowSpec
        || host_preset == QualityPreset::LegacyLowSpec)
        && host_codecs.contains(&VideoCodec::H264)
    {
        return VideoCodec::H264;
    }

    if host_pref != VideoCodec::Auto
        && host_codecs.contains(&host_pref)
        && client_hw.contains(&host_pref)
    {
        return host_pref;
    }

    for candidate in [VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264] {
        if host_codecs.contains(&candidate) && client_hw.contains(&candidate) {
            return candidate;
        }
    }

    req.supported_codecs
        .iter()
        .find(|c| host_codecs.contains(c))
        .copied()
        .unwrap_or(VideoCodec::H264)
}

impl HostAuthProvider for SharedHostState {
    fn lookup_stream_psk(&self, client_id: Option<&str>) -> Option<(Vec<u8>, String)> {
        let cfg = self.config.lock().unwrap();
        if let Some(cid) = client_id {
            if let Some(rec) = cfg.paired_clients.iter().find(|r| r.client_id == cid) {
                return Some((rec.token.as_bytes().to_vec(), rec.name.clone()));
            }
            // If client passed an ID that was revoked, do NOT fall back to master key
            return None;
        }
        let master = self.master_secret.lock().unwrap().clone();
        if master.is_empty() {
            None
        } else {
            Some((master, "Master-Key Client".to_string()))
        }
    }

    fn active_pin_bytes(&self) -> Option<Vec<u8>> {
        let mut guard = self.active_pin.lock().unwrap();
        if let Some(ref p) = *guard {
            if Instant::now() < p.expires_at && p.attempts_left > 0 {
                return Some(p.pin.as_bytes().to_vec());
            }
        }
        *guard = None;
        None
    }

    fn record_pin_attempt(&self, success: bool) {
        let mut guard = self.active_pin.lock().unwrap();
        if success {
            *guard = None;
        } else if let Some(ref mut p) = *guard {
            p.attempts_left = p.attempts_left.saturating_sub(1);
            if p.attempts_left == 0 {
                *guard = None;
            }
        }
    }

    fn register_paired_client(&self, record: PairedClientRecord) -> Result<()> {
        let mut cfg = self.config.lock().unwrap();
        cfg.paired_clients.retain(|c| c.client_id != record.client_id);
        cfg.paired_clients.push(record);
        save_host_config(&cfg)?;
        Ok(())
    }

    fn negotiate_stream(&self, req: &HandshakeRequest) -> StreamNegotiation {
        let cfg = self.config.lock().unwrap().clone();
        let host_codecs = self.video_caps.supported_codecs();

        // Release any previous session display guard before preparing a new one.
        *self.active_display.lock().unwrap() = None;

        let display_guard = prepare_session_display(
            cfg.display_index,
            cfg.use_virtual_display,
            cfg.allow_physical_res_change,
            req.match_resolution,
            req.width,
            req.height,
            req.refresh_rate.max(req.fps),
        );
        let host_w = display_guard.width;
        let host_h = display_guard.height;
        let using_virtual_display = display_guard.is_virtual;
        *self.active_display.lock().unwrap() = Some(display_guard);

        let chosen_codec =
            select_negotiated_codec(&host_codecs, cfg.preferred_codec, req.quality_preset, req);

        // Client is the primary source of truth; host validates against real hardware capabilities
        // and explicit host safety caps (max_fps / max_bitrate_mbps). Host preset only acts as a
        // tie-breaker when the client explicitly asks for Auto.
        let effective_preset = if req.quality_preset != QualityPreset::Auto {
            req.quality_preset
        } else {
            QualityPreset::Auto
        };
        let available_for_preset = vec![chosen_codec];
        let (_c, preset_fps, preset_bitrate) = effective_preset.resolve(
            &available_for_preset,
            host_w,
            host_h,
            req.refresh_rate.max(req.fps),
            chosen_codec,
            req.fps,
            req.bitrate,
        );

        let max_fps = cfg.max_fps.clamp(ts_protocol::MIN_FPS, ts_protocol::MAX_FPS);
        let max_bitrate = cfg
            .max_bitrate_mbps
            .clamp(ts_protocol::MIN_BITRATE_MBPS, ts_protocol::MAX_BITRATE_MBPS);
        let fps = preset_fps.clamp(ts_protocol::MIN_FPS, max_fps);
        let bitrate = preset_bitrate.clamp(ts_protocol::MIN_BITRATE_MBPS, max_bitrate);

        StreamNegotiation {
            codec: chosen_codec,
            fps,
            bitrate,
            host_width: host_w,
            host_height: host_h,
            using_virtual_display,
        }
    }
}

async fn async_main(args: Args) -> Result<()> {
    unsafe {
        windows::Win32::Media::timeBeginPeriod(1);
    }

    info!("=== TurboStream Host v0.3 (Multi-Codec, PIN Pairing, AEAD) ===");

    if !args.worker && !service::is_system() {
        ensure_elevation();
    }

    if service::is_system() {
        info!("🛡️ Running as NT AUTHORITY\\SYSTEM (Full UAC / Secure Desktop / Lock Screen support)");
    } else if service::is_elevated() {
        info!("⚠️ Running as Administrator (not SYSTEM). Install service via GUI or --install-autostart for full UAC support.");
    }

    let mut cfg = load_host_config();
    if cfg.disable_uac_secure_desktop {
        check_and_configure_uac();
    }
    if !args.worker {
        let mut changed = false;
        if let Some(p) = args.port {
            cfg.port = p;
            changed = true;
        }
        if let Some(b) = args.bitrate {
            cfg.bitrate_mbps = b;
            changed = true;
        }
        if let Some(f) = args.fps {
            cfg.fps = f;
            changed = true;
        }
        if let Some(ref bind) = args.bind {
            cfg.bind_ip = bind.clone();
            changed = true;
        }
        if let Some(ref a) = args.audio_device {
            cfg.audio_device = a.clone();
            changed = true;
        }
        if let Some(ref m) = args.mic_device {
            cfg.mic_device = m.clone();
            changed = true;
        }
        if args.no_mic {
            cfg.no_mic = true;
            changed = true;
        }
        if changed || !ts_protocol::host_config_path().exists() {
            let _ = save_host_config(&cfg);
        }
    } else if !ts_protocol::host_config_path().exists() {
        let _ = save_host_config(&cfg);
    }

    let (psk, secret_created) = load_or_create_secret(args.secret.as_deref())?;
    if secret_created {
        info!("🔑 Generated fallback secret key at {}", SECRET_FILE);
    }

    let video_caps = HostVideoCapabilities::probe();
    info!(
        "🎬 Host Video Capabilities: NVENC={:?}, MFT={:?}",
        video_caps.nvenc_codecs, video_caps.mft_codecs
    );

    let state = Arc::new(SharedHostState {
        config: Mutex::new(cfg.clone()),
        master_secret: Mutex::new(psk),
        active_pin: Mutex::new(None),
        active_client: Mutex::new(None),
        active_client_id: Mutex::new(None),
        disconnect_notify: Notify::new(),
        live_controller: Mutex::new(None),
        active_display: Mutex::new(None),
        video_caps,
        cached_devices: Mutex::new((
            Instant::now() - Duration::from_secs(60),
            Vec::new(),
            Vec::new(),
        )),
        last_telemetry_sample: Mutex::new((Instant::now(), 0, 0)),
    });

    // Start secured Named Pipe IPC server for Host GUI
    let ipc_state = state.clone();
    tokio::spawn(async move {
        run_ipc_server(ipc_state).await;
    });

    let listener = TcpListener::bind((cfg.bind_ip.as_str(), cfg.port)).await?;
    let udp_port = cfg.port + 1;
    let socket = Arc::new(ts_protocol::bind_tuned_udp_socket(cfg.bind_ip.as_str(), udp_port)?);
    info!(
        "Listening on TCP {}:{} and UDP {}:{}",
        cfg.bind_ip, cfg.port, cfg.bind_ip, udp_port
    );

    loop {
        info!("Waiting for authenticated client on {}:{}...", cfg.bind_ip, cfg.port);

        let outcome = tokio::select! {
            res = host_handshake(&listener, state.as_ref()) => match res {
                Ok(out) => out,
                Err(e) => {
                    tracing::warn!("Handshake rejected/failed: {}", e);
                    continue;
                }
            },
            _ = tokio::signal::ctrl_c() => {
                info!("Shutting down...");
                break;
            }
        };

        let (mut tcp_stream, req, cipher, negotiated, client_label) = match outcome {
            HostHandshakeOutcome::Paired { record } => {
                info!("✅ Paired new client '{}' ({})", record.name, record.client_id);
                continue;
            }
            HostHandshakeOutcome::Stream {
                stream,
                req,
                cipher,
                negotiated,
                client_label,
            } => (stream, req, cipher, negotiated, client_label),
        };

        info!(
            "Client '{}' connected! Negotiated: {:?}, {}x{} @ {}fps, {}Mbps",
            client_label,
            negotiated.codec,
            negotiated.host_width,
            negotiated.host_height,
            negotiated.fps,
            negotiated.bitrate
        );
        crate::input::release_all_modifiers();

        let client_tcp_addr = tcp_stream.peer_addr()?;
        let client_udp_addr = std::net::SocketAddr::new(client_tcp_addr.ip(), req.udp_port);

        {
            *state.active_client_id.lock().unwrap() = req.client_id.clone();
            *state.last_telemetry_sample.lock().unwrap() = (Instant::now(), 0, 0);
            *state.active_client.lock().unwrap() = Some(ActiveClientInfo {
                label: client_label.clone(),
                ip: client_tcp_addr.ip().to_string(),
                codec: negotiated.codec,
                fps: negotiated.fps,
                bitrate_mbps: negotiated.bitrate,
                resolution: format!("{}x{}", negotiated.host_width, negotiated.host_height),
                using_virtual_display: negotiated.using_virtual_display,
                actual_fps: 0,
                nacks_per_sec: 0,
                idrs_total: 0,
            });
        }

        let cur_cfg = state.config.lock().unwrap().clone();
        let capture_display_idx = state
            .active_display
            .lock()
            .unwrap()
            .as_ref()
            .map(|g| g.display_index)
            .unwrap_or(cur_cfg.display_index);

        let mut capture_opt = None;
        for _ in 0..10 {
            match CaptureSession::new(capture_display_idx) {
                Ok(c) => {
                    capture_opt = Some(c);
                    break;
                }
                Err(e) => {
                    tracing::warn!("DXGI init attempt failed ({}), retrying...", e);
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
            }
        }
        let Some(capture) = capture_opt else {
            tracing::error!("Failed to init DXGI after retries.");
            *state.active_display.lock().unwrap() = None;
            *state.active_client.lock().unwrap() = None;
            continue;
        };

        let (audio_tx, audio_rx) = mpsc::channel::<Vec<f32>>(64);
        let (mic_tx, mic_rx) = mpsc::channel::<Vec<u8>>(64);

        let audio_sys = AudioSystem::start(
            audio_tx,
            mic_rx,
            Some(cur_cfg.audio_device.as_str()),
            Some(cur_cfg.mic_device.as_str()),
            cur_cfg.no_mic,
        )
        .ok();

        let force_idr = Arc::new(AtomicBool::new(false));
        let controller = HostStreamController {
            video_cfg: Arc::new(Mutex::new(LiveVideoConfig {
                display_index: capture_display_idx,
                fps: negotiated.fps,
                bitrate_mbps: negotiated.bitrate,
                codec: negotiated.codec,
                preset: cur_cfg.quality_preset,
            })),
            video_gen: Arc::new(AtomicU64::new(1)),
            force_idr,
            audio: audio_sys.as_ref().map(|a| a.controller()),
            telemetry: Arc::new(streaming::HostStreamTelemetry::default()),
            max_fps: cur_cfg.max_fps,
            max_bitrate_mbps: cur_cfg.max_bitrate_mbps,
        };
        *state.live_controller.lock().unwrap() = Some(controller.clone());

        let (udp_tx, udp_rx) = mpsc::unbounded_channel::<(Vec<u8>, std::net::SocketAddr)>();
        let input_channel = ts_protocol::input_channel::InputChannel::new(udp_tx, client_udp_addr, 1);
        let history = Arc::new(std::sync::RwLock::new(vec![None; 4096]));

        let video_handle = tokio::spawn(video_send_loop_with_cipher(
            socket.clone(),
            client_udp_addr,
            capture,
            controller.clone(),
            history.clone(),
            cipher.clone(),
        ));

        let audio_handle = tokio::spawn(audio_send_loop(
            socket.clone(),
            client_udp_addr,
            audio_rx,
            cipher.clone(),
        ));

        let mut recv_handle = tokio::spawn(recv_loop(
            socket.clone(),
            client_udp_addr,
            mic_tx,
            input_channel,
            udp_rx,
            history,
            controller.clone(),
            cipher,
        ));

        let mut tcp_disconnect_handle = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut buf = [0u8; 16];
            loop {
                match tcp_stream.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    _ => {}
                }
            }
        });

        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                video_handle.abort();
                audio_handle.abort();
                recv_handle.abort();
                tcp_disconnect_handle.abort();
                break;
            }
            _ = state.disconnect_notify.notified() => {
                info!("Session terminated via Host Control Panel.");
                crate::input::release_all_modifiers();
                video_handle.abort();
                audio_handle.abort();
                recv_handle.abort();
                tcp_disconnect_handle.abort();
            }
            _ = &mut tcp_disconnect_handle => {
                info!("Client disconnected (TCP closed).");
                crate::input::release_all_modifiers();
                video_handle.abort();
                audio_handle.abort();
                recv_handle.abort();
            }
            _ = &mut recv_handle => {
                info!("Client disconnected (UDP receive stopped).");
                crate::input::release_all_modifiers();
                video_handle.abort();
                audio_handle.abort();
                tcp_disconnect_handle.abort();
            }
        }

        drop(audio_sys);
        *state.live_controller.lock().unwrap() = None;
        *state.active_display.lock().unwrap() = None;
        *state.active_client.lock().unwrap() = None;
        *state.active_client_id.lock().unwrap() = None;
    }

    Ok(())
}

async fn run_ipc_server(state: Arc<SharedHostState>) {
    let mut first = true;
    loop {
        let server = match create_restricted_pipe_server(first) {
            Ok(s) => {
                first = false;
                s
            }
            Err(e) => {
                tracing::warn!("IPC named pipe error: {}", e);
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
        };

        if server.connect().await.is_err() {
            continue;
        }

        let st = state.clone();
        tokio::spawn(async move {
            let mut pipe = server;
            let Ok(req) = read_ipc::<_, IpcRequest>(&mut pipe).await else {
                return;
            };
            let resp = handle_ipc_request(&st, req);
            let _ = write_ipc(&mut pipe, &resp).await;
        });
    }
}

fn handle_ipc_request(state: &SharedHostState, req: IpcRequest) -> IpcResponse {
    match req {
        IpcRequest::GetStatus => {
            // Cache DXGI display + WASAPI audio enumeration for 15s so IPC status polls never cause game micro-stutters
            let (displays, audio_outputs) = {
                let mut cache = state.cached_devices.lock().unwrap();
                if cache.0.elapsed() >= Duration::from_secs(15) || cache.1.is_empty() {
                    let d = list_displays()
                        .into_iter()
                        .map(|d| DisplayEntry {
                            index: d.index,
                            label: format!("Display {}: {} ({}x{})", d.index, d.name, d.width, d.height),
                        })
                        .collect();
                    let a = enumerate_host_audio_devices().outputs;
                    *cache = (Instant::now(), d, a);
                }
                (cache.1.clone(), cache.2.clone())
            };
            let backend = if !state.video_caps.nvenc_codecs.is_empty() {
                format!("NVENC ({:?})", state.video_caps.nvenc_codecs)
            } else {
                format!("Windows MFT ({:?})", state.video_caps.mft_codecs)
            };

            let (active_pin, pin_ttl_secs) = {
                let mut g = state.active_pin.lock().unwrap();
                if let Some(ref p) = *g {
                    if Instant::now() < p.expires_at {
                        (
                            Some(p.pin.clone()),
                            p.expires_at.saturating_duration_since(Instant::now()).as_secs(),
                        )
                    } else {
                        *g = None;
                        (None, 0)
                    }
                } else {
                    (None, 0)
                }
            };

            let mut active_client = state.active_client.lock().unwrap().clone();
            if let (Some(cli), Some(ctrl)) =
                (&mut active_client, &*state.live_controller.lock().unwrap())
            {
                {
                    let v = ctrl.video_cfg.lock().unwrap();
                    cli.fps = v.fps;
                    cli.bitrate_mbps = v.bitrate_mbps;
                    cli.codec = v.codec;
                }
                let frames_now = ctrl.telemetry.frames_sent.load(Ordering::Relaxed);
                let nacks_now = ctrl.telemetry.nacks_served.load(Ordering::Relaxed);
                let idrs_now = ctrl.telemetry.idrs_sent.load(Ordering::Relaxed);
                let mut sample = state.last_telemetry_sample.lock().unwrap();
                let elapsed = sample.0.elapsed().as_secs_f64();
                if elapsed >= 0.2 {
                    cli.actual_fps = ((frames_now.saturating_sub(sample.1)) as f64 / elapsed).round() as u32;
                    cli.nacks_per_sec = ((nacks_now.saturating_sub(sample.2)) as f64 / elapsed).round() as u32;
                    *sample = (Instant::now(), frames_now, nacks_now);
                }
                cli.idrs_total = idrs_now;
            }

            IpcResponse::Status(HostRuntimeStatus {
                running_as_system: service::is_system(),
                is_elevated: service::is_elevated(),
                active_client,
                active_pin,
                pin_ttl_secs,
                supported_codecs: state.video_caps.supported_codecs(),
                encoder_backend: backend,
                sudovda_available: is_sudovda_available(),
                displays,
                audio_outputs,
                config: state.config.lock().unwrap().clone(),
            })
        }
        IpcRequest::GeneratePin => {
            let Ok(bytes) = ts_protocol::crypto::random_bytes::<4>() else {
                return IpcResponse::Error("RNG error".into());
            };
            let num = u32::from_le_bytes(bytes) % 1_000_000;
            let pin = format!("{:06}", num);
            *state.active_pin.lock().unwrap() = Some(ActivePairingPin {
                pin: pin.clone(),
                expires_at: Instant::now() + Duration::from_secs(120),
                attempts_left: 5,
            });
            IpcResponse::PinGenerated { pin, ttl_secs: 120 }
        }
        IpcRequest::UpdateConfig(mut new_cfg) => {
            let (prev_cfg, existing_paired) = {
                let g = state.config.lock().unwrap();
                (g.clone(), g.paired_clients.clone())
            };
            new_cfg.paired_clients = existing_paired;

            let max_fps = new_cfg
                .max_fps
                .clamp(ts_protocol::MIN_FPS, ts_protocol::MAX_FPS);
            let max_bitrate = new_cfg
                .max_bitrate_mbps
                .clamp(ts_protocol::MIN_BITRATE_MBPS, ts_protocol::MAX_BITRATE_MBPS);
            new_cfg.max_fps = max_fps;
            new_cfg.max_bitrate_mbps = max_bitrate;

            if let Some(ref ctrl) = *state.live_controller.lock().unwrap() {
                // Only push video changes that the host operator actually modified so
                // saving audio/security settings never clobbers the client's negotiated stream.
                let mut v = ctrl.video_cfg.lock().unwrap();
                let mut video_changed = false;
                if new_cfg.display_index != prev_cfg.display_index {
                    v.display_index = new_cfg.display_index;
                    video_changed = true;
                }
                if new_cfg.fps != prev_cfg.fps {
                    v.fps = new_cfg.fps.clamp(ts_protocol::MIN_FPS, max_fps);
                    video_changed = true;
                } else if v.fps > max_fps {
                    v.fps = max_fps;
                    video_changed = true;
                }
                if new_cfg.bitrate_mbps != prev_cfg.bitrate_mbps {
                    v.bitrate_mbps = new_cfg
                        .bitrate_mbps
                        .clamp(ts_protocol::MIN_BITRATE_MBPS, max_bitrate);
                    video_changed = true;
                } else if v.bitrate_mbps > max_bitrate {
                    v.bitrate_mbps = max_bitrate;
                    video_changed = true;
                }
                if new_cfg.preferred_codec != prev_cfg.preferred_codec
                    && new_cfg.preferred_codec != VideoCodec::Auto
                {
                    v.codec = new_cfg.preferred_codec;
                    video_changed = true;
                }
                if new_cfg.quality_preset != prev_cfg.quality_preset {
                    v.preset = new_cfg.quality_preset;
                    video_changed = true;
                }
                let (updated_fps, updated_bitrate, updated_codec) =
                    (v.fps, v.bitrate_mbps, v.codec);
                drop(v);
                if video_changed {
                    ctrl.video_gen.fetch_add(1, Ordering::SeqCst);
                }

                if let Some(ref mut cli) = *state.active_client.lock().unwrap() {
                    cli.fps = updated_fps;
                    cli.bitrate_mbps = updated_bitrate;
                    cli.codec = updated_codec;
                }

                if let Some(ref a) = ctrl.audio {
                    a.set_audio_device(new_cfg.audio_device.clone());
                    a.set_mic_device(new_cfg.mic_device.clone());
                    a.set_no_mic(new_cfg.no_mic);
                }
            }

            *state.config.lock().unwrap() = new_cfg.clone();
            if let Err(e) = save_host_config(&new_cfg) {
                return IpcResponse::Error(format!("Saved live, disk write failed: {}", e));
            }
            IpcResponse::Ok
        }
        IpcRequest::RevokeClient(cid) => {
            {
                let mut cfg = state.config.lock().unwrap();
                cfg.paired_clients.retain(|c| c.client_id != cid);
                if let Err(e) = save_host_config(&cfg) {
                    return IpcResponse::Error(e.to_string());
                }
            }
            if state.active_client_id.lock().unwrap().as_deref() == Some(cid.as_str()) {
                state.disconnect_notify.notify_waiters();
            }
            IpcResponse::Ok
        }
        IpcRequest::DisconnectClient => {
            state.disconnect_notify.notify_waiters();
            IpcResponse::Ok
        }
        IpcRequest::GetFallbackSecret => {
            let sec = String::from_utf8_lossy(&state.master_secret.lock().unwrap()).to_string();
            IpcResponse::FallbackSecret(sec)
        }
    }
}

fn load_or_create_secret(cli_secret: Option<&str>) -> Result<(Vec<u8>, bool)> {
    if let Some(s) = cli_secret {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Ok((trimmed.as_bytes().to_vec(), false));
        }
    }
    if let Ok(env_secret) = std::env::var("TURBOSTREAM_SECRET") {
        let trimmed = env_secret.trim().to_string();
        if !trimmed.is_empty() {
            return Ok((trimmed.into_bytes(), false));
        }
    }
    let path = std::path::Path::new(SECRET_FILE);
    if path.exists() {
        let content = std::fs::read_to_string(path)?;
        let trimmed = content.trim();
        if !trimmed.is_empty() {
            return Ok((trimmed.as_bytes().to_vec(), false));
        }
    }

    std::fs::create_dir_all(SECRET_DIR)?;
    let token = generate_secret_token()?;
    std::fs::write(path, format!("{}\n", token))?;
    let _ = std::process::Command::new("icacls")
        .args([
            SECRET_DIR,
            "/inheritance:r",
            "/grant:r",
            "SYSTEM:(OI)(CI)F",
            "/grant:r",
            "Administrators:(OI)(CI)F",
        ])
        .output();

    Ok((token.into_bytes(), true))
}

fn check_and_configure_uac() {
    use std::process::Command;
    let output = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "(Get-ItemProperty -Path 'HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System' -Name 'PromptOnSecureDesktop' -ErrorAction SilentlyContinue).PromptOnSecureDesktop",
        ])
        .output();

    if let Ok(out) = output {
        let val_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if val_str == "1" {
            let _ = Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    "Set-ItemProperty -Path 'HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System' -Name 'PromptOnSecureDesktop' -Value 0 -ErrorAction SilentlyContinue",
                ])
                .output();
        }
    }
}

fn ensure_elevation() {
    if service::is_elevated() {
        return;
    }
    let Ok(current_exe) = std::env::current_exe() else {
        return;
    };
    let current_dir = std::env::current_dir()
        .unwrap_or_else(|_| current_exe.parent().unwrap().to_path_buf());
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let ps_args = raw_args
        .iter()
        .map(|a| format!("'{}'", a.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(", ");
    let script = if ps_args.is_empty() {
        format!(
            "Start-Process -FilePath '{}' -WorkingDirectory '{}' -Verb RunAs",
            current_exe.display().to_string().replace('\'', "''"),
            current_dir.display().to_string().replace('\'', "''")
        )
    } else {
        format!(
            "Start-Process -FilePath '{}' -ArgumentList @({}) -WorkingDirectory '{}' -Verb RunAs",
            current_exe.display().to_string().replace('\'', "''"),
            ps_args,
            current_dir.display().to_string().replace('\'', "''")
        )
    };
    if let Ok(s) = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .status()
    {
        if s.success() {
            std::process::exit(0);
        }
    }
}

fn install_autostart(args: &Args) -> Result<()> {
    if !service::is_elevated() {
        let current_exe = std::env::current_exe()?;
        let mut arg_list = vec!["'--install-autostart'".to_string()];
        if args.in_place {
            arg_list.push("'--in-place'".to_string());
        }
        let script = format!(
            "$p = Start-Process -FilePath '{}' -ArgumentList @({}) -Verb RunAs -Wait -PassThru; exit $p.ExitCode",
            current_exe.display().to_string().replace('\'', "''"),
            arg_list.join(", ")
        );
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .status()?;
        if !status.success() {
            return Err(anyhow::anyhow!(
                "Elevated service installation failed or was cancelled (status: {})",
                status
            ));
        }
        return Ok(());
    }

    let _ = load_or_create_secret(args.secret.as_deref())?;
    let installed_path = service::install_system_service(args.in_place)?;
    println!("✅ TurboStreamHost Windows Service installed at {}", installed_path.display());
    Ok(())
}

fn uninstall_autostart() -> Result<()> {
    if !service::is_elevated() {
        let current_exe = std::env::current_exe()?;
        let script = format!(
            "$p = Start-Process -FilePath '{}' -ArgumentList '--uninstall-autostart' -Verb RunAs -Wait -PassThru; exit $p.ExitCode",
            current_exe.display().to_string().replace('\'', "''")
        );
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .status()?;
        if !status.success() {
            return Err(anyhow::anyhow!(
                "Elevated service removal failed or was cancelled (status: {})",
                status
            ));
        }
        return Ok(());
    }
    service::uninstall_system_service()?;
    println!("✅ TurboStreamHost service removed.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::select_negotiated_codec;
    use ts_protocol::{HandshakeMode, HandshakeRequest, HardwareTier, QualityPreset, VideoCodec};

    fn dummy_req(
        supported: Vec<VideoCodec>,
        preferred: VideoCodec,
        preset: QualityPreset,
    ) -> HandshakeRequest {
        HandshakeRequest {
            magic: 0,
            version: 4,
            mode: HandshakeMode::Stream,
            client_nonce: [0u8; 32],
            client_id: None,
            supported_codecs: supported.clone(),
            hw_codecs: supported,
            preferred_codec: preferred,
            quality_preset: preset,
            hardware_tier: HardwareTier::Balanced,
            width: 1920,
            height: 1080,
            refresh_rate: 60,
            match_resolution: true,
            fps: 60,
            bitrate: 20,
            udp_port: 9871,
        }
    }

    #[test]
    fn client_explicit_h264_overrides_host_hevc() {
        let host_codecs = vec![VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264];
        let req = dummy_req(
            vec![VideoCodec::Hevc, VideoCodec::H264],
            VideoCodec::H264,
            QualityPreset::Balanced,
        );
        assert_eq!(
            select_negotiated_codec(&host_codecs, VideoCodec::Hevc, QualityPreset::Balanced, &req),
            VideoCodec::H264
        );
    }

    #[test]
    fn legacy_preset_forces_h264_when_client_codec_is_auto() {
        let host_codecs = vec![VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264];
        let req = dummy_req(
            vec![VideoCodec::Hevc, VideoCodec::H264],
            VideoCodec::Auto,
            QualityPreset::LegacyLowSpec,
        );
        assert_eq!(
            select_negotiated_codec(&host_codecs, VideoCodec::Hevc, QualityPreset::Auto, &req),
            VideoCodec::H264
        );
    }

    #[test]
    fn auto_client_uses_best_common_or_host_preference() {
        let host_codecs = vec![VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264];
        let req = dummy_req(
            vec![VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264],
            VideoCodec::Auto,
            QualityPreset::UltraLowLatency,
        );
        assert_eq!(
            select_negotiated_codec(&host_codecs, VideoCodec::Auto, QualityPreset::Auto, &req),
            VideoCodec::Av1
        );
        assert_eq!(
            select_negotiated_codec(&host_codecs, VideoCodec::Hevc, QualityPreset::Auto, &req),
            VideoCodec::Hevc
        );
    }

    #[test]
    fn auto_avoids_software_only_av1_or_hevc() {
        let host_codecs = vec![VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264];
        let mut req = dummy_req(
            vec![VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264],
            VideoCodec::Auto,
            QualityPreset::Auto,
        );
        req.hw_codecs = vec![VideoCodec::H264];
        assert_eq!(
            select_negotiated_codec(&host_codecs, VideoCodec::Hevc, QualityPreset::Auto, &req),
            VideoCodec::H264
        );
    }
}
