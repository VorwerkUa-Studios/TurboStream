use crate::audio::{enumerate_audio_devices, AudioDeviceList};
use crate::video::decoder::{probe_client_capabilities, ClientHardwareCapabilities};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use ts_protocol::{
    client_pair_with_pin, load_client_config, save_client_config, ClientConfig, QualityPreset,
    ResolutionMode, SavedHostProfile, VideoCodec, MAX_BITRATE_MBPS, MAX_RESOLUTION_HEIGHT,
    MAX_RESOLUTION_WIDTH, MIN_BITRATE_MBPS, MIN_RESOLUTION_HEIGHT, MIN_RESOLUTION_WIDTH,
    STANDARD_FPS_OPTIONS,
};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ClientLiveTelemetry {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub using_virtual_display: bool,
    pub target_fps: u32,
    pub actual_fps: u32,
    pub bitrate_mbps: u32,
    pub decoder_backend: String,
    pub nacks_per_sec: u32,
    pub idrs_total: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ClientLiveIpc {
    SetAudioOutput(String, bool /* auto_switch */),
    SetMicInput(String, bool /* auto_switch */),
    SetNoMic(bool),
    SetHostBitrate(u32),
    SetHostFps(u32),
    SetHostDisplay(u32),
    Disconnect,
}

#[derive(Clone, PartialEq, Eq)]
enum Tab {
    Hosts,
    AudioDevices,
    Hardware,
}

pub fn run_client_gui() -> anyhow::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([760.0, 560.0])
            .with_min_inner_size([620.0, 460.0])
            .with_title("TurboStream Client"),
        ..Default::default()
    };

    eframe::run_native(
        "TurboStream Client",
        options,
        Box::new(|_cc| Ok(Box::new(ClientGuiApp::new()))),
    )
    .map_err(|e| anyhow::anyhow!("Client GUI error: {}", e))
}

struct ClientGuiApp {
    rt: tokio::runtime::Runtime,
    cfg: ClientConfig,
    caps: ClientHardwareCapabilities,
    audio_devs: AudioDeviceList,
    last_audio_scan: Instant,
    tab: Tab,

    // New/Edit host form
    edit_id: Option<String>,
    form_name: String,
    form_ip: String,
    form_port: u16,
    form_pin: String,
    form_secret: String,
    form_codec: VideoCodec,
    form_preset: QualityPreset,
    form_res_mode: ResolutionMode,
    form_custom_w: u32,
    form_custom_h: u32,
    form_fps: u32,
    form_bitrate: u32,
    form_windowed: bool,

    // Active child stream process
    stream_child: Option<Child>,
    stream_last_err: Arc<Mutex<Option<String>>>,
    live_telemetry: Arc<Mutex<Option<ClientLiveTelemetry>>>,
    live_display_idx: u32,
    live_bitrate: u32,
    live_fps: u32,

    status_msg: Arc<Mutex<Option<(bool, String)>>>,
    pairing_busy: Arc<Mutex<bool>>,
    paired_result: Arc<Mutex<Option<SavedHostProfile>>>,
}

impl ClientGuiApp {
    fn new() -> Self {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        let cfg = load_client_config();
        let caps = probe_client_capabilities();
        let audio_devs = enumerate_audio_devices();

        let (default_codec, default_fps, default_bitrate) = caps.recommended_preset.resolve(
            if !caps.hw_codecs.is_empty() {
                &caps.hw_codecs
            } else {
                &caps.supported_codecs
            },
            1920,
            1080,
            60,
            VideoCodec::Auto,
            60,
            20,
        );

        let mut app = Self {
            rt,
            cfg: cfg.clone(),
            caps: caps.clone(),
            audio_devs,
            last_audio_scan: Instant::now(),
            tab: Tab::Hosts,
            edit_id: None,
            form_name: "Home PC".into(),
            form_ip: "".into(),
            form_port: 9870,
            form_pin: String::new(),
            form_secret: String::new(),
            form_codec: default_codec,
            form_preset: QualityPreset::Auto,
            form_res_mode: ResolutionMode::MatchClient,
            form_custom_w: 1920,
            form_custom_h: 1080,
            form_fps: default_fps,
            form_bitrate: default_bitrate,
            form_windowed: false,
            stream_child: None,
            stream_last_err: Arc::new(Mutex::new(None)),
            live_telemetry: Arc::new(Mutex::new(None)),
            live_display_idx: 0,
            live_bitrate: default_bitrate,
            live_fps: default_fps,
            status_msg: Arc::new(Mutex::new(None)),
            pairing_busy: Arc::new(Mutex::new(false)),
            paired_result: Arc::new(Mutex::new(None)),
        };

        // Restore last selected host (or first saved host) into the form
        let initial_profile = cfg
            .selected_host_id
            .as_ref()
            .and_then(|sid| cfg.hosts.iter().find(|h| &h.id == sid).cloned())
            .or_else(|| cfg.hosts.first().cloned());

        if let Some(p) = initial_profile {
            app.load_profile_into_form(&p);
        }
        app
    }

    fn load_profile_into_form(&mut self, p: &SavedHostProfile) {
        self.edit_id = Some(p.id.clone());
        self.form_name = p.name.clone();
        self.form_ip = p.address.clone();
        self.form_port = p.port;
        self.form_secret = p.secret.clone();
        self.form_codec = p.preferred_codec;
        self.form_preset = p.quality_preset;
        self.form_res_mode = p.resolution_mode;
        self.form_custom_w = p.custom_width;
        self.form_custom_h = p.custom_height;
        self.form_fps = p.fps;
        self.form_bitrate = p.bitrate_mbps;
        self.form_windowed = p.windowed;
        self.live_bitrate = p.bitrate_mbps;
        self.live_fps = p.fps;
    }

    fn save_current_form(&mut self) -> Option<String> {
        let addr = self.form_ip.trim().to_string();
        if addr.is_empty() {
            *self.status_msg.lock().unwrap() = Some((false, "Enter Host IP or hostname first.".into()));
            return None;
        }
        let id = self.edit_id.clone().unwrap_or_else(|| {
            format!(
                "host_{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
            )
        });

        let existing_cid = self
            .cfg
            .hosts
            .iter()
            .find(|h| h.id == id)
            .and_then(|h| h.client_id.clone());

        let profile = SavedHostProfile {
            id: id.clone(),
            name: if self.form_name.trim().is_empty() {
                addr.clone()
            } else {
                self.form_name.trim().to_string()
            },
            address: addr,
            port: self.form_port,
            client_id: existing_cid,
            secret: self.form_secret.trim().to_string(),
            preferred_codec: self.form_codec,
            quality_preset: self.form_preset,
            resolution_mode: self.form_res_mode,
            custom_width: self.form_custom_w.clamp(MIN_RESOLUTION_WIDTH, MAX_RESOLUTION_WIDTH),
            custom_height: self.form_custom_h.clamp(MIN_RESOLUTION_HEIGHT, MAX_RESOLUTION_HEIGHT),
            fps: self.form_fps,
            bitrate_mbps: self.form_bitrate.clamp(MIN_BITRATE_MBPS, MAX_BITRATE_MBPS),
            windowed: self.form_windowed,
        };

        if let Some(slot) = self.cfg.hosts.iter_mut().find(|h| h.id == id) {
            *slot = profile;
        } else {
            self.cfg.hosts.push(profile);
        }
        self.cfg.selected_host_id = Some(id.clone());
        let _ = save_client_config(&self.cfg);
        self.edit_id = Some(id.clone());
        Some(id)
    }

    fn launch_stream(&mut self, profile_id: &str) {
        if self.stream_child.is_some() {
            *self.status_msg.lock().unwrap() = Some((false, "A stream session is already running.".into()));
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        *self.stream_last_err.lock().unwrap() = None;
        *self.live_telemetry.lock().unwrap() = None;
        match Command::new(exe)
            .args(["--stream", "--profile-id", profile_id])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(mut child) => {
                let err_buf = self.stream_last_err.clone();
                let tele_buf = self.live_telemetry.clone();
                if let Some(stdout) = child.stdout.take() {
                    let err_buf_out = err_buf.clone();
                    std::thread::spawn(move || {
                        use std::io::BufRead;
                        for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
                            let trimmed = line.trim();
                            if let Some(json) = trimmed.strip_prefix("TS_TELEMETRY:") {
                                if let Ok(t) = serde_json::from_str::<ClientLiveTelemetry>(json) {
                                    *tele_buf.lock().unwrap() = Some(t);
                                }
                                continue;
                            }
                            if !trimmed.is_empty() && (trimmed.contains("Error") || trimmed.contains("ERROR") || trimmed.contains("failed") || trimmed.contains("Missing")) {
                                *err_buf_out.lock().unwrap() = Some(trimmed.to_string());
                            }
                        }
                    });
                }
                if let Some(stderr) = child.stderr.take() {
                    std::thread::spawn(move || {
                        use std::io::BufRead;
                        for line in std::io::BufReader::new(stderr).lines().map_while(Result::ok) {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                *err_buf.lock().unwrap() = Some(trimmed.to_string());
                            }
                        }
                    });
                }
                self.stream_child = Some(child);
                *self.status_msg.lock().unwrap() =
                    Some((true, "Stream launched! Use this window anytime to hot-swap audio/mic/bitrate.".into()));
            }
            Err(e) => {
                *self.status_msg.lock().unwrap() = Some((false, format!("Failed to launch stream: {}", e)));
            }
        }
    }

    fn send_live_ipc(&mut self, msg: ClientLiveIpc) {
        if let Some(ref mut child) = self.stream_child {
            if let Some(ref mut stdin) = child.stdin {
                if let Ok(line) = serde_json::to_string(&msg) {
                    let _ = writeln!(stdin, "{}", line);
                    let _ = stdin.flush();
                }
            }
        }
    }
}

impl eframe::App for ClientGuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Check if child stream exited
        if let Some(ref mut child) = self.stream_child {
            if let Ok(Some(status)) = child.try_wait() {
                self.stream_child = None;
                *self.live_telemetry.lock().unwrap() = None;
                let detail = self.stream_last_err.lock().unwrap().take();
                *self.status_msg.lock().unwrap() = Some((
                    status.success(),
                    if status.success() {
                        "Stream closed cleanly.".into()
                    } else if let Some(d) = detail {
                        format!("Stream failed ({}): {}", status, d)
                    } else {
                        format!("Stream exited with {}.", status)
                    },
                ));
            }
        }

        // Check if PIN pairing finished
        let paired_opt = self.paired_result.lock().unwrap().take();
        if let Some(new_prof) = paired_opt {
            if let Some(slot) = self.cfg.hosts.iter_mut().find(|h| h.id == new_prof.id) {
                *slot = new_prof.clone();
            } else {
                self.cfg.hosts.push(new_prof.clone());
            }
            self.cfg.selected_host_id = Some(new_prof.id.clone());
            let _ = save_client_config(&self.cfg);
            self.load_profile_into_form(&new_prof);
        }

        let is_streaming = self.stream_child.is_some();

        // Only scan audio devices when on Audio tab so streaming never suffers PipeWire/ALSA probes
        if self.tab == Tab::AudioDevices && self.last_audio_scan.elapsed() >= Duration::from_secs(4) {
            self.audio_devs = enumerate_audio_devices();
            self.last_audio_scan = Instant::now();
        }

        ctx.request_repaint_after(if is_streaming {
            Duration::from_secs(2)
        } else {
            Duration::from_millis(500)
        });

        egui::TopBottomPanel::top("client_top").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading("TurboStream Client");
                ui.separator();
                ui.selectable_value(&mut self.tab, Tab::Hosts, "Hosts & Connect");
                ui.selectable_value(&mut self.tab, Tab::AudioDevices, "Audio & Mic (Live)");
                ui.selectable_value(&mut self.tab, Tab::Hardware, "Hardware & Codecs");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if is_streaming {
                        if ui.button("Disconnect Stream").clicked() {
                            self.send_live_ipc(ClientLiveIpc::Disconnect);
                        }
                        ui.colored_label(egui::Color32::from_rgb(46, 204, 113), "STREAMING");
                    } else {
                        ui.weak("Ready");
                    }
                });
            });
            ui.add_space(4.0);
        });

        egui::TopBottomPanel::bottom("client_bottom").show(ctx, |ui| {
            if let Some((ok, ref msg)) = *self.status_msg.lock().unwrap() {
                let c = if ok {
                    egui::Color32::from_rgb(46, 204, 113)
                } else {
                    egui::Color32::from_rgb(231, 76, 60)
                };
                ui.colored_label(c, msg);
            } else {
                ui.weak(format!(
                    "Detected: {} | Tier: {}",
                    self.caps.decoder_backend,
                    self.caps.hardware_tier.as_str()
                ));
            }
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                Tab::Hosts => self.render_hosts_tab(ui, is_streaming),
                Tab::AudioDevices => self.render_audio_tab(ui, is_streaming),
                Tab::Hardware => self.render_hardware_tab(ui, is_streaming),
            });
        });
    }
}

impl ClientGuiApp {
    fn render_hosts_tab(&mut self, ui: &mut egui::Ui, is_streaming: bool) {
        ui.columns(2, |cols| {
            cols[0].group(|ui| {
                ui.horizontal(|ui| {
                    ui.heading("Saved Hosts");
                    if ui.button("+ New").clicked() {
                        self.edit_id = None;
                        self.form_name = "New PC".into();
                        self.form_ip.clear();
                        self.form_port = 9870;
                        self.form_secret.clear();
                        self.form_pin.clear();
                    }
                });
                ui.add_space(4.0);

                let hosts_clone = self.cfg.hosts.clone();
                let mut delete_id = None;
                let mut connect_id = None;

                for p in &hosts_clone {
                    let selected = self.edit_id.as_deref() == Some(p.id.as_str());
                    ui.group(|ui| {
                        ui.horizontal(|ui| {
                            if ui.selectable_label(selected, &p.name).clicked() {
                                self.load_profile_into_form(p);
                                self.cfg.selected_host_id = Some(p.id.clone());
                                let _ = save_client_config(&self.cfg);
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button("X").clicked() {
                                    delete_id = Some(p.id.clone());
                                }
                                if !is_streaming && !p.address.is_empty() && ui.button("Connect").clicked() {
                                    connect_id = Some(p.id.clone());
                                }
                            });
                        });
                        let auth_badge = if p.client_id.is_some() {
                            "Paired (PIN)"
                        } else if !p.secret.is_empty() {
                            "Master Key"
                        } else {
                            "Not paired"
                        };
                        ui.weak(format!("{}:{} • {:?} • {}", p.address, p.port, p.preferred_codec, auth_badge));
                    });
                }

                if let Some(did) = delete_id {
                    self.cfg.hosts.retain(|h| h.id != did);
                    let _ = save_client_config(&self.cfg);
                    if self.edit_id.as_deref() == Some(did.as_str()) {
                        self.edit_id = None;
                    }
                }
                if let Some(cid) = connect_id {
                    if self.edit_id.as_deref() == Some(cid.as_str()) && !self.form_ip.trim().is_empty() {
                        let _ = self.save_current_form();
                    } else if let Some(prof) = self.cfg.hosts.iter().find(|h| h.id == cid).cloned() {
                        self.load_profile_into_form(&prof);
                    }
                    self.cfg.selected_host_id = Some(cid.clone());
                    let _ = save_client_config(&self.cfg);
                    self.launch_stream(&cid);
                }
            });

            cols[1].group(|ui| {
                ui.heading("Host Settings & Pairing");
                ui.add_space(4.0);

                let mut form_changed = false;
                ui.horizontal(|ui| {
                    ui.label("Name:");
                    if ui.text_edit_singleline(&mut self.form_name).changed() {
                        form_changed = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("IP / Hostname:");
                    if ui.text_edit_singleline(&mut self.form_ip).changed() {
                        form_changed = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Port:");
                    if ui.add(egui::DragValue::new(&mut self.form_port).range(1024..=65534)).changed() {
                        form_changed = true;
                    }
                    if ui.checkbox(&mut self.form_windowed, "Windowed").changed() {
                        form_changed = true;
                    }
                });

                ui.separator();
                ui.label("Option A: Pair with 6-Digit Host PIN (Recommended):");
                let busy = *self.pairing_busy.lock().unwrap();
                ui.horizontal(|ui| {
                    ui.add_enabled(!busy, egui::TextEdit::singleline(&mut self.form_pin).hint_text("6-digit PIN"));
                    if ui.add_enabled(!busy, egui::Button::new("Pair by PIN")).clicked() {
                        if let Some(profile_id) = self.save_current_form() {
                            let host = self.form_ip.trim().to_string();
                            let port = self.form_port;
                            let name = self.form_name.clone();
                            let dev_name = self.cfg.device_name.clone();
                            let pin = self.form_pin.trim().to_string();
                            let codec = self.form_codec;
                            let preset = self.form_preset;
                            let res_mode = self.form_res_mode;
                            let custom_w = self.form_custom_w;
                            let custom_h = self.form_custom_h;
                            let fps = self.form_fps;
                            let bitrate = self.form_bitrate;
                            let windowed = self.form_windowed;

                            let busy_flag = self.pairing_busy.clone();
                            let msg_ref = self.status_msg.clone();
                            let res_ref = self.paired_result.clone();
                            *busy_flag.lock().unwrap() = true;

                            self.rt.spawn(async move {
                                let res = client_pair_with_pin(&host, port, &dev_name, &pin).await;
                                *busy_flag.lock().unwrap() = false;
                                match res {
                                    Ok((cid, token)) => {
                                        *res_ref.lock().unwrap() = Some(SavedHostProfile {
                                            id: profile_id,
                                            name,
                                            address: host,
                                            port,
                                            client_id: Some(cid),
                                            secret: token,
                                            preferred_codec: codec,
                                            quality_preset: preset,
                                            resolution_mode: res_mode,
                                            custom_width: custom_w,
                                            custom_height: custom_h,
                                            fps,
                                            bitrate_mbps: bitrate,
                                            windowed,
                                        });
                                        *msg_ref.lock().unwrap() = Some((true, "Paired securely! Click Connect to start.".into()));
                                    }
                                    Err(e) => {
                                        *msg_ref.lock().unwrap() = Some((false, format!("Pairing failed: {}", e)));
                                    }
                                }
                            });
                        }
                    }
                });

                ui.add_space(4.0);
                ui.label("Option B: Manual Master Secret (if not pairing by PIN):");
                if ui.add(egui::TextEdit::singleline(&mut self.form_secret).password(true).hint_text("ts_...")).changed() {
                    form_changed = true;
                }

                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Resolution:");
                    egui::ComboBox::from_id_salt("cli_res_mode")
                        .selected_text(self.form_res_mode.as_str())
                        .show_ui(ui, |ui| {
                            for m in [
                                ResolutionMode::MatchClient,
                                ResolutionMode::HostNative,
                                ResolutionMode::Custom,
                            ] {
                                if ui.selectable_value(&mut self.form_res_mode, m, m.as_str()).changed() {
                                    form_changed = true;
                                }
                            }
                        });
                });
                if self.form_res_mode == ResolutionMode::Custom {
                    ui.horizontal(|ui| {
                        ui.label("Size:");
                        if ui.add(egui::DragValue::new(&mut self.form_custom_w).range(MIN_RESOLUTION_WIDTH..=MAX_RESOLUTION_WIDTH)).changed() {
                            form_changed = true;
                        }
                        ui.label("x");
                        if ui.add(egui::DragValue::new(&mut self.form_custom_h).range(MIN_RESOLUTION_HEIGHT..=MAX_RESOLUTION_HEIGHT)).changed() {
                            form_changed = true;
                        }
                    });
                }

                ui.horizontal(|ui| {
                    ui.label("Preset:");
                    egui::ComboBox::from_id_salt("cli_preset")
                        .selected_text(self.form_preset.as_str())
                        .show_ui(ui, |ui| {
                            for p in [
                                QualityPreset::Auto,
                                QualityPreset::LegacyLowSpec,
                                QualityPreset::Balanced,
                                QualityPreset::UltraLowLatency,
                                QualityPreset::Custom,
                            ] {
                                if ui.selectable_value(&mut self.form_preset, p, p.as_str()).changed() {
                                    if p == QualityPreset::Auto {
                                        self.form_codec = VideoCodec::Auto;
                                    } else if let Some(spec) = p.spec() {
                                        let hw = if !self.caps.hw_codecs.is_empty() {
                                            &self.caps.hw_codecs
                                        } else {
                                            &self.caps.supported_codecs
                                        };
                                        let (c, f, b) = p.resolve(
                                            hw,
                                            self.form_custom_w,
                                            self.form_custom_h,
                                            60,
                                            spec.preferred_codec,
                                            spec.fps,
                                            spec.bitrate_mbps_1080p60,
                                        );
                                        self.form_codec = c;
                                        self.form_fps = f;
                                        self.form_bitrate = b;
                                    }
                                    form_changed = true;
                                }
                            }
                        });
                });

                let manual_enabled = self.form_preset == QualityPreset::Custom;
                ui.add_enabled_ui(manual_enabled, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Codec:");
                        egui::ComboBox::from_id_salt("cli_codec")
                            .selected_text(self.form_codec.as_str())
                            .show_ui(ui, |ui| {
                                for c in [VideoCodec::Auto, VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264] {
                                    if ui.selectable_value(&mut self.form_codec, c, c.as_str()).changed() {
                                        form_changed = true;
                                    }
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label("FPS:");
                        for f in STANDARD_FPS_OPTIONS {
                            if ui.selectable_value(&mut self.form_fps, f, format!("{}", f)).changed() {
                                form_changed = true;
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Bitrate (Mbps):");
                        if ui.add(egui::Slider::new(&mut self.form_bitrate, MIN_BITRATE_MBPS..=MAX_BITRATE_MBPS)).changed() {
                            form_changed = true;
                        }
                    });
                });
                if !manual_enabled {
                    if self.form_preset == QualityPreset::Auto {
                        ui.weak("Auto selects the best common HW codec, your screen Hz, and optimal bitrate.");
                    } else {
                        ui.weak("Preset manages codec/FPS/bitrate automatically. Switch to Custom (Manual) to tune.");
                    }
                }

                if form_changed && self.edit_id.is_some() && !self.form_ip.trim().is_empty() {
                    let _ = self.save_current_form();
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Save Host").clicked() {
                        if self.save_current_form().is_some() {
                            *self.status_msg.lock().unwrap() = Some((true, "Host profile saved.".into()));
                        }
                    }
                    if !is_streaming && ui.button("Save & Connect").clicked() {
                        if let Some(pid) = self.save_current_form() {
                            self.launch_stream(&pid);
                        }
                    }
                });
            });
        });

        // Persist live bitrate/FPS changes to the active host profile
        if is_streaming {
            ui.add_space(8.0);
            ui.group(|ui| {
                ui.heading("Live Stream Controls & Telemetry");
                if let Some(t) = self.live_telemetry.lock().unwrap().clone() {
                    let vdisp_tag = if t.using_virtual_display {
                        " [Virtual Display]"
                    } else {
                        ""
                    };
                    ui.label(format!(
                        "Stream: {}x{}{} | {} | Target {} fps (Actual {} fps) | {} Mbps",
                        t.width, t.height, vdisp_tag, t.codec, t.target_fps, t.actual_fps, t.bitrate_mbps
                    ));
                    ui.horizontal(|ui| {
                        let is_sw = t.decoder_backend.contains("Software");
                        ui.label("Active Decoder:");
                        if is_sw {
                            ui.colored_label(
                                egui::Color32::from_rgb(231, 76, 60),
                                format!("{} (WARNING: high CPU! Switch Codec to H.264)", t.decoder_backend),
                            );
                        } else {
                            ui.colored_label(
                                egui::Color32::from_rgb(46, 204, 113),
                                &t.decoder_backend,
                            );
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(format!("Network: {} NACKs/s | {} Keyframes (IDR)", t.nacks_per_sec, t.idrs_total));
                        if t.nacks_per_sec > 15 {
                            ui.colored_label(egui::Color32::from_rgb(241, 196, 15), "(Packet loss)");
                        }
                    });
                    ui.add_space(4.0);
                } else {
                    ui.weak("Connecting / waiting for stream telemetry...");
                }
                ui.horizontal(|ui| {
                    ui.label("Bitrate (Mbps):");
                    let slider_resp = ui.add(egui::Slider::new(&mut self.live_bitrate, MIN_BITRATE_MBPS..=MAX_BITRATE_MBPS));
                    if slider_resp.drag_stopped() || (slider_resp.changed() && !slider_resp.dragged()) {
                        self.send_live_ipc(ClientLiveIpc::SetHostBitrate(self.live_bitrate));
                        if let Some(ref eid) = self.edit_id {
                            if let Some(slot) = self.cfg.hosts.iter_mut().find(|h| &h.id == eid) {
                                slot.bitrate_mbps = self.live_bitrate;
                                self.form_bitrate = self.live_bitrate;
                                let _ = save_client_config(&self.cfg);
                            }
                        }
                    }
                    ui.label("Monitor #:");
                    if ui.add(egui::DragValue::new(&mut self.live_display_idx).range(0..=8)).changed() {
                        self.send_live_ipc(ClientLiveIpc::SetHostDisplay(self.live_display_idx));
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("FPS:");
                    for f in STANDARD_FPS_OPTIONS {
                        if ui.selectable_value(&mut self.live_fps, f, format!("{}", f)).changed() {
                            self.send_live_ipc(ClientLiveIpc::SetHostFps(self.live_fps));
                            if let Some(ref eid) = self.edit_id {
                                if let Some(slot) = self.cfg.hosts.iter_mut().find(|h| &h.id == eid) {
                                    slot.fps = self.live_fps;
                                    self.form_fps = self.live_fps;
                                    let _ = save_client_config(&self.cfg);
                                }
                            }
                        }
                    }
                });
            });
        }
    }

    fn render_audio_tab(&mut self, ui: &mut egui::Ui, is_streaming: bool) {
        ui.group(|ui| {
            ui.heading("Playback & Microphone Devices (Hot-Swap)");
            ui.label("Switch headphones, Bluetooth headsets, or microphones at any time without restarting the stream.");
            ui.add_space(6.0);

            let mut changed_out = false;
            let mut changed_in = false;
            let mut changed_mic_mute = false;

            if ui
                .checkbox(
                    &mut self.cfg.auto_switch_audio,
                    "Auto-follow system default output/input when plugging headphones or Bluetooth",
                )
                .changed()
            {
                changed_out = true;
                changed_in = true;
            }

            ui.horizontal(|ui| {
                ui.label("Sound Output (Headphones/Speakers):");
                egui::ComboBox::from_id_salt("cli_audio_out")
                    .selected_text(&self.cfg.output_audio_device)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(&mut self.cfg.output_audio_device, "auto".into(), "Auto (Follow System Default)")
                            .changed()
                        {
                            changed_out = true;
                        }
                        for dev in &self.audio_devs.outputs {
                            if ui
                                .selectable_value(&mut self.cfg.output_audio_device, dev.clone(), dev)
                                .changed()
                            {
                                changed_out = true;
                            }
                        }
                    });
            });

            ui.horizontal(|ui| {
                ui.label("Microphone Input:");
                egui::ComboBox::from_id_salt("cli_audio_in")
                    .selected_text(&self.cfg.input_mic_device)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(&mut self.cfg.input_mic_device, "auto".into(), "Auto (Follow System Default)")
                            .changed()
                        {
                            changed_in = true;
                        }
                        for dev in &self.audio_devs.inputs {
                            if ui
                                .selectable_value(&mut self.cfg.input_mic_device, dev.clone(), dev)
                                .changed()
                            {
                                changed_in = true;
                            }
                        }
                    });
            });

            if ui
                .checkbox(
                    &mut self.cfg.no_mic,
                    "Mute / Disable microphone forwarding (keeps Bluetooth in Stereo A2DP quality!)",
                )
                .changed()
            {
                changed_mic_mute = true;
            }

            ui.weak("Tip: For Bluetooth headphones with mic, keep Output on your Bluetooth headset and pin Microphone to your laptop's built-in mic to avoid 16kHz mono HFP mode.");

            if changed_out || changed_in || changed_mic_mute {
                let _ = save_client_config(&self.cfg);
                if is_streaming {
                    if changed_out {
                        self.send_live_ipc(ClientLiveIpc::SetAudioOutput(
                            self.cfg.output_audio_device.clone(),
                            self.cfg.auto_switch_audio,
                        ));
                    }
                    if changed_in {
                        self.send_live_ipc(ClientLiveIpc::SetMicInput(
                            self.cfg.input_mic_device.clone(),
                            self.cfg.auto_switch_audio,
                        ));
                    }
                    if changed_mic_mute {
                        self.send_live_ipc(ClientLiveIpc::SetNoMic(self.cfg.no_mic));
                    }
                }
            }
        });
    }

    fn render_hardware_tab(&mut self, ui: &mut egui::Ui, _is_streaming: bool) {
        ui.group(|ui| {
            ui.heading("Auto-Detected Client Capabilities");
            ui.label(format!("Decoder Backend: {}", self.caps.decoder_backend));
            ui.label(format!("Hardware Tier: {}", self.caps.hardware_tier.as_str()));
            ui.label(format!("Recommended Preset: {}", self.caps.recommended_preset.as_str()));
            let codecs: Vec<&str> = self.caps.supported_codecs.iter().map(|c| c.as_str()).collect();
            let hw_codecs: Vec<&str> = self.caps.hw_codecs.iter().map(|c| c.as_str()).collect();
            ui.label(format!("Supported Codecs (All): {}", codecs.join(", ")));
            ui.label(format!(
                "Hardware-Decoded Codecs: {}",
                if hw_codecs.is_empty() {
                    "None (Software fallback)".to_string()
                } else {
                    hw_codecs.join(", ")
                }
            ));

            ui.add_space(8.0);
            if ui
                .checkbox(&mut self.cfg.force_software_decode, "Force Software CPU Decoding (compatibility fallback)")
                .changed()
            {
                let _ = save_client_config(&self.cfg);
            }
            if ui
                .checkbox(&mut self.cfg.keyboard_grab, "Grab system shortcuts (Win, Alt+Tab, PrintScreen)")
                .changed()
            {
                let _ = save_client_config(&self.cfg);
            }
            if ui.button("Re-Probe Hardware").clicked() {
                self.caps = probe_client_capabilities();
            }
        });
    }
}
