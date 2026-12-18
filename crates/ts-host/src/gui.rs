use crate::audio::enumerate_host_audio_devices;
use crate::ipc::{
    send_ipc_request, DisplayEntry, HostRuntimeStatus, IpcRequest, IpcResponse,
};
use crate::service::{is_elevated, SERVICE_NAME};
use crate::video::capture::list_displays;
use crate::video::virtual_display::is_sudovda_available;
use eframe::egui;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use ts_protocol::{
    load_host_config, save_host_config, HostConfig, QualityPreset, VideoCodec, MAX_BITRATE_MBPS,
    MAX_FPS, MIN_BITRATE_MBPS, MIN_FPS, STANDARD_FPS_OPTIONS,
};

#[derive(Clone, PartialEq, Eq)]
enum Tab {
    Dashboard,
    VideoAudio,
    Security,
}

#[derive(Default, Clone)]
struct AsyncUiState {
    connected_to_host: bool,
    status: Option<HostRuntimeStatus>,
    service_installed: bool,
    service_running: bool,
    sudovda_available: bool,
    local_ips: Vec<(String, String)>,
    fallback_secret: Option<String>,
    last_message: Option<(bool, String)>,
}

pub fn run_host_gui() -> anyhow::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([720.0, 560.0])
            .with_min_inner_size([600.0, 460.0])
            .with_title("TurboStream Host Control Panel"),
        ..Default::default()
    };

    eframe::run_native(
        "TurboStream Host",
        options,
        Box::new(|_cc| Ok(Box::new(HostGuiApp::new()))),
    )
    .map_err(|e| anyhow::anyhow!("GUI error: {}", e))
}

struct HostGuiApp {
    rt: tokio::runtime::Runtime,
    shared: Arc<Mutex<AsyncUiState>>,
    draft_cfg: HostConfig,
    draft_dirty: bool,
    tab: Tab,
    last_poll: Instant,
    show_secret: bool,
}

impl HostGuiApp {
    fn new() -> Self {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        let shared = Arc::new(Mutex::new(AsyncUiState {
            local_ips: enumerate_local_ips(),
            ..Default::default()
        }));
        let draft_cfg = load_host_config();
        let mut app = Self {
            rt,
            shared,
            draft_cfg,
            draft_dirty: false,
            tab: Tab::Dashboard,
            last_poll: Instant::now() - Duration::from_secs(10),
            show_secret: false,
        };
        app.poll_status();
        app
    }

    fn poll_status(&mut self) {
        self.last_poll = Instant::now();
        let shared = self.shared.clone();
        self.rt.spawn(async move {
            let (svc_installed, svc_running) = query_windows_service_state();
            let sudovda_ok = is_sudovda_available();
            let ipc_res = send_ipc_request(IpcRequest::GetStatus).await;
            let mut st = shared.lock().unwrap();
            st.service_installed = svc_installed;
            st.service_running = svc_running;
            st.sudovda_available = sudovda_ok;
            match ipc_res {
                Ok(IpcResponse::Status(s)) => {
                    st.connected_to_host = true;
                    st.sudovda_available = s.sudovda_available;
                    st.status = Some(s);
                }
                _ => {
                    st.connected_to_host = false;
                    st.status = None;
                }
            }
        });
    }

    fn send_action(&self, req: IpcRequest, ok_msg: &str) {
        let shared = self.shared.clone();
        let msg = ok_msg.to_string();
        self.rt.spawn(async move {
            match send_ipc_request(req).await {
                Ok(IpcResponse::PinGenerated { pin, ttl_secs }) => {
                    let mut st = shared.lock().unwrap();
                    if let Some(ref mut runtime) = st.status {
                        runtime.active_pin = Some(pin.clone());
                        runtime.pin_ttl_secs = ttl_secs;
                    }
                    st.last_message = Some((true, format!("Pairing PIN: {} ({}s)", pin, ttl_secs)));
                }
                Ok(IpcResponse::FallbackSecret(sec)) => {
                    let mut st = shared.lock().unwrap();
                    st.fallback_secret = Some(sec);
                }
                Ok(IpcResponse::Error(e)) => {
                    let mut st = shared.lock().unwrap();
                    st.last_message = Some((false, e));
                }
                Ok(_) => {
                    let mut st = shared.lock().unwrap();
                    st.last_message = Some((true, msg));
                }
                Err(e) => {
                    let mut st = shared.lock().unwrap();
                    st.last_message = Some((false, format!("Host IPC unreachable: {}", e)));
                }
            }
        });
    }

    fn run_elevated_action(&self, args: Vec<String>, ok_msg: &str) {
        let shared = self.shared.clone();
        let msg = ok_msg.to_string();
        self.rt.spawn_blocking(move || {
            let exe = match std::env::current_exe() {
                Ok(p) => p,
                Err(e) => {
                    shared.lock().unwrap().last_message = Some((false, e.to_string()));
                    return;
                }
            };
            let res = if is_elevated() {
                Command::new(&exe).args(&args).status()
            } else {
                let ps_args = args
                    .iter()
                    .map(|a| format!("'{}'", a.replace('\'', "''")))
                    .collect::<Vec<_>>()
                    .join(", ");
                let script = format!(
                    "Start-Process -FilePath '{}' -ArgumentList @({}) -Verb RunAs -Wait",
                    exe.display().to_string().replace('\'', "''"),
                    ps_args
                );
                Command::new("powershell")
                    .args(["-NoProfile", "-Command", &script])
                    .status()
            };
            let mut st = shared.lock().unwrap();
            match res {
                Ok(s) if s.success() => st.last_message = Some((true, msg)),
                Ok(s) => st.last_message = Some((false, format!("Exited with status {}", s))),
                Err(e) => st.last_message = Some((false, e.to_string())),
            }
        });
    }
}

impl eframe::App for HostGuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if !minimized && self.last_poll.elapsed() >= Duration::from_secs(3) {
            self.poll_status();
            if !self.draft_dirty {
                if let Some(ref st) = self.shared.lock().unwrap().status {
                    self.draft_cfg = st.config.clone();
                }
            }
        }
        ctx.request_repaint_after(if minimized {
            Duration::from_secs(5)
        } else {
            Duration::from_secs(2)
        });

        let snapshot = self.shared.lock().unwrap().clone();

        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading("TurboStream Host");
                ui.separator();
                ui.selectable_value(&mut self.tab, Tab::Dashboard, "Dashboard");
                ui.selectable_value(&mut self.tab, Tab::VideoAudio, "Video & Audio");
                ui.selectable_value(&mut self.tab, Tab::Security, "Security & Pairing");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (dot_color, label) = if snapshot.connected_to_host {
                        let sys = snapshot
                            .status
                            .as_ref()
                            .map(|s| s.running_as_system)
                            .unwrap_or(false);
                        if sys {
                            (egui::Color32::from_rgb(46, 204, 113), "ONLINE (SYSTEM)")
                        } else {
                            (egui::Color32::from_rgb(241, 196, 15), "ONLINE (User/Admin)")
                        }
                    } else {
                        (egui::Color32::from_rgb(231, 76, 60), "OFFLINE")
                    };
                    ui.colored_label(dot_color, label);
                });
            });
            ui.add_space(4.0);
        });

        egui::TopBottomPanel::bottom("bottom_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some((ok, ref msg)) = snapshot.last_message {
                    let color = if ok {
                        egui::Color32::from_rgb(46, 204, 113)
                    } else {
                        egui::Color32::from_rgb(231, 76, 60)
                    };
                    ui.colored_label(color, msg);
                } else {
                    ui.weak("Changes to Display, Audio, Mic, Bitrate, and FPS apply live without restarting.");
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.draft_dirty {
                        let btn = egui::Button::new(
                            egui::RichText::new("Apply & Save Changes")
                                .color(egui::Color32::WHITE)
                                .strong(),
                        )
                        .fill(egui::Color32::from_rgb(39, 174, 96));
                        if ui.add(btn).clicked() {
                            self.draft_dirty = false;
                            let cfg = self.draft_cfg.clone();
                            if snapshot.connected_to_host {
                                self.send_action(
                                    IpcRequest::UpdateConfig(cfg),
                                    "Settings applied live and saved.",
                                );
                            } else {
                                match save_host_config(&cfg) {
                                    Ok(_) => {
                                        self.shared.lock().unwrap().last_message =
                                            Some((true, "Saved to host.toml".into()));
                                    }
                                    Err(e) => {
                                        let tmp = std::env::temp_dir().join("turbostream_pending_host.toml");
                                        if let Ok(toml_str) = toml::to_string_pretty(&cfg) {
                                            if std::fs::write(&tmp, toml_str).is_ok() {
                                                self.run_elevated_action(
                                                    vec![
                                                        "--apply-config".into(),
                                                        tmp.to_string_lossy().to_string(),
                                                    ],
                                                    "Saved to host.toml with Administrator privileges.",
                                                );
                                                return;
                                            }
                                        }
                                        self.shared.lock().unwrap().last_message =
                                            Some((false, format!("Save failed: {}", e)));
                                    }
                                }
                            }
                        }
                    }
                });
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                Tab::Dashboard => self.render_dashboard(ui, &snapshot),
                Tab::VideoAudio => self.render_video_audio(ui, &snapshot),
                Tab::Security => self.render_security(ui, &snapshot),
            });
        });
    }
}

impl HostGuiApp {
    fn render_dashboard(&mut self, ui: &mut egui::Ui, snap: &AsyncUiState) {
        ui.group(|ui| {
            ui.heading("Service & Privileges");
            ui.add_space(4.0);
            if let Some(ref st) = snap.status {
                if st.running_as_system {
                    ui.colored_label(
                        egui::Color32::from_rgb(46, 204, 113),
                        "Running as NT AUTHORITY\\SYSTEM — UAC prompts, Task Manager, and Lock Screen are fully interactive.",
                    );
                } else {
                    ui.colored_label(
                        egui::Color32::from_rgb(241, 196, 15),
                        "Running without SYSTEM service — UAC admin prompts cannot be clicked remotely. Install the SYSTEM service below.",
                    );
                }
                ui.label(format!("Encoder Backend: {}", st.encoder_backend));
            } else {
                ui.label("Host streamer is currently stopped or unreachable via IPC.");
            }
            if snap.sudovda_available {
                ui.colored_label(
                    egui::Color32::from_rgb(46, 204, 113),
                    "Virtual Display (SudoVDA): Installed — dynamic client resolution matching enabled.",
                );
            } else {
                ui.weak("Virtual Display (SudoVDA): Not installed (optional). Host uses native monitor or fallback mode.");
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if !snap.service_installed {
                    if ui.button("Install & Start SYSTEM Service").clicked() {
                        self.run_elevated_action(
                            vec!["--install-autostart".into()],
                            "TurboStreamHost SYSTEM service installed and started!",
                        );
                    }
                } else {
                    if !snap.service_running && ui.button("Start Service").clicked() {
                        let shared = self.shared.clone();
                        self.rt.spawn_blocking(move || {
                            run_sc_elevated(&["start", SERVICE_NAME], shared, "Service started.");
                        });
                    }
                    if snap.service_running && ui.button("Stop Service").clicked() {
                        let shared = self.shared.clone();
                        self.rt.spawn_blocking(move || {
                            run_sc_elevated(&["stop", SERVICE_NAME], shared, "Service stopped.");
                        });
                    }
                    if ui.button("Reinstall / Update Service Binary").clicked() {
                        self.run_elevated_action(
                            vec!["--install-autostart".into()],
                            "Service updated and restarted!",
                        );
                    }
                    if ui.button("Uninstall Service").clicked() {
                        self.run_elevated_action(
                            vec!["--uninstall-autostart".into()],
                            "Service uninstalled.",
                        );
                    }
                }

                if !snap.connected_to_host && ui.button("Launch Foreground Host").clicked() {
                    let exe = std::env::current_exe().unwrap();
                    let _ = Command::new(exe).arg("--headless").spawn();
                }
            });
        });

        ui.add_space(8.0);
        ui.group(|ui| {
            ui.heading("Active Session");
            if let Some(ref st) = snap.status {
                if let Some(ref cli) = st.active_client {
                    ui.label(format!("Client: {} ({})", cli.label, cli.ip));
                    let vdisp_tag = if cli.using_virtual_display {
                        " [Virtual Display]"
                    } else {
                        ""
                    };
                    ui.label(format!(
                        "Stream: {}{} | {} | Target {} fps (Actual {} fps) | {} Mbps",
                        cli.resolution,
                        vdisp_tag,
                        cli.codec.as_str(),
                        cli.fps,
                        cli.actual_fps,
                        cli.bitrate_mbps
                    ));
                    ui.horizontal(|ui| {
                        ui.label(format!(
                            "Telemetry: {} NACKs/s | {} IDRs",
                            cli.nacks_per_sec, cli.idrs_total
                        ));
                        if cli.nacks_per_sec > 15 {
                            ui.colored_label(
                                egui::Color32::from_rgb(241, 196, 15),
                                "(High packet loss)",
                            );
                        }
                    });
                    if ui.button("Disconnect Client").clicked() {
                        self.send_action(IpcRequest::DisconnectClient, "Client disconnected.");
                    }
                } else {
                    ui.weak("Waiting for authenticated client connection...");
                }
            } else {
                ui.weak("No active host process.");
            }
        });

        ui.add_space(8.0);
        ui.group(|ui| {
            ui.heading("Network & Custom Bind IP");
            ui.horizontal(|ui| {
                ui.label("Bind IP:");
                if ui.text_edit_singleline(&mut self.draft_cfg.bind_ip).changed() {
                    self.draft_dirty = true;
                }
                ui.label("Port:");
                if ui.add(egui::DragValue::new(&mut self.draft_cfg.port).range(1024..=65534)).changed() {
                    self.draft_dirty = true;
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if ui.selectable_label(self.draft_cfg.bind_ip == "0.0.0.0", "0.0.0.0 (All)").clicked() {
                    self.draft_cfg.bind_ip = "0.0.0.0".into();
                    self.draft_dirty = true;
                }
                for (iface, ip) in &snap.local_ips {
                    let label = format!("{} ({})", iface, ip);
                    if ui.selectable_label(self.draft_cfg.bind_ip == *ip, label).clicked() {
                        self.draft_cfg.bind_ip = ip.clone();
                        self.draft_dirty = true;
                    }
                }
            });
            ui.weak("Tip: Select your Tailscale/ZeroTier IP to block LAN exposure, or 0.0.0.0 for both LAN + VPN.");
        });
    }

    fn render_video_audio(&mut self, ui: &mut egui::Ui, snap: &AsyncUiState) {
        let displays: Vec<DisplayEntry> = snap
            .status
            .as_ref()
            .map(|s| s.displays.clone())
            .unwrap_or_else(|| {
                list_displays()
                    .into_iter()
                    .map(|d| DisplayEntry {
                        index: d.index,
                        label: format!("Display {}: {} ({}x{})", d.index, d.name, d.width, d.height),
                    })
                    .collect()
            });

        let audio_outputs: Vec<String> = snap
            .status
            .as_ref()
            .map(|s| s.audio_outputs.clone())
            .unwrap_or_else(|| enumerate_host_audio_devices().outputs);

        ui.group(|ui| {
            ui.heading("Display & Resolution Matching");
            ui.horizontal(|ui| {
                ui.label("Fallback Monitor:");
                let cur_disp = displays
                    .iter()
                    .find(|d| d.index == self.draft_cfg.display_index)
                    .map(|d| d.label.clone())
                    .unwrap_or_else(|| format!("Display {}", self.draft_cfg.display_index));
                egui::ComboBox::from_id_salt("host_disp_combo")
                    .selected_text(cur_disp)
                    .show_ui(ui, |ui| {
                        for d in &displays {
                            if ui.selectable_value(&mut self.draft_cfg.display_index, d.index, &d.label).changed() {
                                self.draft_dirty = true;
                            }
                        }
                    });
            });
            if ui
                .checkbox(
                    &mut self.draft_cfg.use_virtual_display,
                    "Use SudoVDA virtual monitor to match connecting client resolution (recommended)",
                )
                .changed()
            {
                self.draft_dirty = true;
            }
            if ui
                .checkbox(
                    &mut self.draft_cfg.allow_physical_res_change,
                    "Fallback: temporarily change physical monitor resolution to match client",
                )
                .changed()
            {
                self.draft_dirty = true;
            }
        });

        ui.add_space(8.0);
        ui.group(|ui| {
            ui.heading("Default Video Preset & Host Caps");
            ui.weak("Client profile settings take priority; Host defaults are used when Client is set to Auto.");
            ui.horizontal(|ui| {
                ui.label("Default Preset:");
                egui::ComboBox::from_id_salt("host_preset_combo")
                    .selected_text(self.draft_cfg.quality_preset.as_str())
                    .show_ui(ui, |ui| {
                        for p in [
                            QualityPreset::Auto,
                            QualityPreset::LegacyLowSpec,
                            QualityPreset::Balanced,
                            QualityPreset::UltraLowLatency,
                            QualityPreset::Custom,
                        ] {
                            if ui.selectable_value(&mut self.draft_cfg.quality_preset, p, p.as_str()).changed() {
                                if let Some(spec) = p.spec() {
                                    self.draft_cfg.preferred_codec = spec.preferred_codec;
                                    self.draft_cfg.fps = spec.fps;
                                    self.draft_cfg.bitrate_mbps = spec.bitrate_mbps_1080p60;
                                } else if p == QualityPreset::Auto {
                                    self.draft_cfg.preferred_codec = VideoCodec::Auto;
                                }
                                self.draft_dirty = true;
                            }
                        }
                    });
            });

            let manual_enabled = self.draft_cfg.quality_preset == QualityPreset::Custom;
            ui.add_enabled_ui(manual_enabled, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Codec:");
                    egui::ComboBox::from_id_salt("host_codec_combo")
                        .selected_text(self.draft_cfg.preferred_codec.as_str())
                        .show_ui(ui, |ui| {
                            for c in [VideoCodec::Auto, VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264] {
                                if ui.selectable_value(&mut self.draft_cfg.preferred_codec, c, c.as_str()).changed() {
                                    self.draft_dirty = true;
                                }
                            }
                        });
                });

                ui.horizontal(|ui| {
                    ui.label("Default Bitrate (Mbps):");
                    if ui.add(egui::Slider::new(&mut self.draft_cfg.bitrate_mbps, MIN_BITRATE_MBPS..=MAX_BITRATE_MBPS)).changed() {
                        self.draft_dirty = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Default FPS:");
                    for f in STANDARD_FPS_OPTIONS {
                        if ui.selectable_value(&mut self.draft_cfg.fps, f, format!("{} fps", f)).changed() {
                            self.draft_dirty = true;
                        }
                    }
                });
            });
            if !manual_enabled {
                ui.weak("Switch Default Preset to Custom (Manual) to override codec/FPS/bitrate manually.");
            }

            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Host Max Bitrate (Mbps):");
                if ui.add(egui::Slider::new(&mut self.draft_cfg.max_bitrate_mbps, MIN_BITRATE_MBPS..=MAX_BITRATE_MBPS)).changed() {
                    self.draft_dirty = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("Host Max FPS:");
                if ui.add(egui::Slider::new(&mut self.draft_cfg.max_fps, MIN_FPS..=MAX_FPS)).changed() {
                    self.draft_dirty = true;
                }
            });
        });

        ui.add_space(8.0);
        ui.group(|ui| {
            ui.heading("Audio & Microphone (Hot-Swap)");
            ui.horizontal(|ui| {
                ui.label("Game Audio Source:");
                egui::ComboBox::from_id_salt("host_audio_combo")
                    .selected_text(&self.draft_cfg.audio_device)
                    .show_ui(ui, |ui| {
                        if ui.selectable_value(&mut self.draft_cfg.audio_device, "auto".into(), "Auto (Follow Windows / Steam)").changed() {
                            self.draft_dirty = true;
                        }
                        if ui.selectable_value(&mut self.draft_cfg.audio_device, "default".into(), "Windows Default Output").changed() {
                            self.draft_dirty = true;
                        }
                        for dev in &audio_outputs {
                            if ui.selectable_value(&mut self.draft_cfg.audio_device, dev.clone(), dev).changed() {
                                self.draft_dirty = true;
                            }
                        }
                    });
            });

            ui.horizontal(|ui| {
                ui.label("Client Mic Output (Virtual Cable):");
                egui::ComboBox::from_id_salt("host_mic_combo")
                    .selected_text(&self.draft_cfg.mic_device)
                    .show_ui(ui, |ui| {
                        if ui.selectable_value(&mut self.draft_cfg.mic_device, "CABLE Input".into(), "CABLE Input (VB-CABLE)").changed() {
                            self.draft_dirty = true;
                        }
                        for dev in &audio_outputs {
                            if ui.selectable_value(&mut self.draft_cfg.mic_device, dev.clone(), dev).changed() {
                                self.draft_dirty = true;
                            }
                        }
                    });
            });

            if ui.checkbox(&mut self.draft_cfg.no_mic, "Disable client microphone forwarding").changed() {
                self.draft_dirty = true;
            }
        });
    }

    fn render_security(&mut self, ui: &mut egui::Ui, snap: &AsyncUiState) {
        ui.group(|ui| {
            ui.heading("6-Digit One-Time PIN Pairing");
            ui.label("Use PIN pairing to authorize a new laptop/PC without copying secret files manually.");
            ui.add_space(6.0);

            if let Some(ref st) = snap.status {
                if let Some(ref pin) = st.active_pin {
                    ui.horizontal(|ui| {
                        ui.label("Active PIN:");
                        ui.heading(egui::RichText::new(pin).color(egui::Color32::from_rgb(46, 204, 113)).strong());
                        ui.label(format!("(expires in {}s)", st.pin_ttl_secs));
                    });
                }
            }

            if ui.button("Generate 6-Digit Pairing PIN").clicked() {
                self.send_action(IpcRequest::GeneratePin, "Pairing PIN generated.");
            }
        });

        ui.add_space(8.0);
        ui.group(|ui| {
            ui.heading("Paired Clients");
            let clients = snap
                .status
                .as_ref()
                .map(|s| s.config.paired_clients.clone())
                .unwrap_or_else(|| self.draft_cfg.paired_clients.clone());

            if clients.is_empty() {
                ui.weak("No individually paired clients yet. Pair one using the PIN generator above.");
            } else {
                for rec in &clients {
                    ui.horizontal(|ui| {
                        ui.label(format!("{} ({})", rec.name, rec.client_id));
                        if ui.button("Revoke").clicked() {
                            self.send_action(
                                IpcRequest::RevokeClient(rec.client_id.clone()),
                                "Client revoked.",
                            );
                        }
                    });
                }
            }
        });

        ui.add_space(8.0);
        ui.group(|ui| {
            ui.heading("Windows UAC Compatibility");
            if ui
                .checkbox(
                    &mut self.draft_cfg.disable_uac_secure_desktop,
                    "Disable UAC Secure Desktop dimming (PromptOnSecureDesktop=0) on host restart",
                )
                .changed()
            {
                self.draft_dirty = true;
            }
            ui.weak("Off by default for security. Only enable if UAC prompts do not show when running without the SYSTEM service.");
        });

        ui.add_space(8.0);
        ui.group(|ui| {
            ui.heading("Fallback Master Key (CLI Compatibility)");
            ui.horizontal(|ui| {
                if ui.button(if self.show_secret { "Hide Secret" } else { "Reveal Secret" }).clicked() {
                    self.show_secret = !self.show_secret;
                    if self.show_secret {
                        self.send_action(IpcRequest::GetFallbackSecret, "");
                    }
                }
                if self.show_secret {
                    if let Some(ref sec) = snap.fallback_secret {
                        ui.code(sec);
                        if ui.button("Copy").clicked() {
                            ui.ctx().copy_text(sec.clone());
                        }
                    } else {
                        ui.weak("Start host/service to read C:\\ProgramData\\TurboStream\\secret.key");
                    }
                }
            });
        });
    }
}

fn enumerate_local_ips() -> Vec<(String, String)> {
    let Ok(ifaces) = local_ip_address::list_afinet_netifas() else {
        return Vec::new();
    };
    ifaces
        .into_iter()
        .filter_map(|(name, ip)| match ip {
            std::net::IpAddr::V4(v4) if !v4.is_loopback() => Some((name, v4.to_string())),
            _ => None,
        })
        .collect()
}

fn query_windows_service_state() -> (bool, bool) {
    let Ok(out) = Command::new("sc").args(["query", SERVICE_NAME]).output() else {
        return (false, false);
    };
    if !out.status.success() {
        return (false, false);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let running = text.contains("RUNNING");
    (true, running)
}

fn run_sc_elevated(sc_args: &[&str], shared: Arc<Mutex<AsyncUiState>>, ok_msg: &str) {
    let res = if is_elevated() {
        Command::new("sc").args(sc_args).status()
    } else {
        let arg_str = sc_args
            .iter()
            .map(|s| format!("'{}'", s))
            .collect::<Vec<_>>()
            .join(", ");
        let script = format!("Start-Process -FilePath 'sc.exe' -ArgumentList @({}) -Verb RunAs -Wait", arg_str);
        Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .status()
    };
    let mut st = shared.lock().unwrap();
    match res {
        Ok(s) if s.success() => st.last_message = Some((true, ok_msg.to_string())),
        Ok(s) => st.last_message = Some((false, format!("sc exited with {}", s))),
        Err(e) => st.last_message = Some((false, e.to_string())),
    }
}
