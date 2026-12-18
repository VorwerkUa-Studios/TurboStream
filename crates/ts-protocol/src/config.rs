use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Single source of truth for stream parameter bounds across protocol, host, and client.
pub const MIN_BITRATE_MBPS: u32 = 2;
pub const MAX_BITRATE_MBPS: u32 = 150;
pub const MIN_FPS: u32 = 15;
pub const MAX_FPS: u32 = 240;
pub const MIN_RESOLUTION_WIDTH: u32 = 640;
pub const MAX_RESOLUTION_WIDTH: u32 = 7680;
pub const MIN_RESOLUTION_HEIGHT: u32 = 480;
pub const MAX_RESOLUTION_HEIGHT: u32 = 4320;
pub const STANDARD_FPS_OPTIONS: [u32; 5] = [30, 60, 90, 120, 144];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum VideoCodec {
    #[default]
    Auto,
    Av1,
    Hevc,
    H264,
}

impl VideoCodec {
    pub fn as_str(&self) -> &'static str {
        match self {
            VideoCodec::Auto => "Auto (Best HW)",
            VideoCodec::Av1 => "AV1",
            VideoCodec::Hevc => "HEVC (H.265)",
            VideoCodec::H264 => "H.264",
        }
    }

    /// Relative bitrate multiplier compared to H.264 for similar perceptual quality.
    pub fn bitrate_efficiency(self) -> f64 {
        match self {
            VideoCodec::Av1 => 0.58,
            VideoCodec::Hevc => 0.72,
            VideoCodec::H264 | VideoCodec::Auto => 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ResolutionMode {
    /// Dynamically match the connecting client's display resolution and refresh rate.
    #[default]
    MatchClient,
    /// Keep the host monitor's current resolution untouched.
    HostNative,
    /// Use an explicit custom resolution configured on the client profile.
    Custom,
}

impl ResolutionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ResolutionMode::MatchClient => "Match Client Screen",
            ResolutionMode::HostNative => "Keep Host Native",
            ResolutionMode::Custom => "Custom",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum HardwareTier {
    Legacy,
    #[default]
    Balanced,
    Ultra,
}

impl HardwareTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            HardwareTier::Legacy => "Legacy / Low-Spec",
            HardwareTier::Balanced => "Balanced",
            HardwareTier::Ultra => "Ultra / Modern GPU",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum QualityPreset {
    #[default]
    Auto,
    LegacyLowSpec,
    Balanced,
    UltraLowLatency,
    Custom,
}

#[derive(Debug, Clone, Copy)]
pub struct PresetSpec {
    pub preferred_codec: VideoCodec,
    pub fps: u32,
    pub bitrate_mbps_1080p60: u32,
}

impl QualityPreset {
    pub fn as_str(&self) -> &'static str {
        match self {
            QualityPreset::Auto => "Auto (Hardware & Screen)",
            QualityPreset::LegacyLowSpec => "Compatibility (H.264, 60 fps, 12 Mbps)",
            QualityPreset::Balanced => "Balanced (HEVC/H.264, 60 fps, 20 Mbps)",
            QualityPreset::UltraLowLatency => "Ultra (AV1/HEVC, 120 fps, 40 Mbps)",
            QualityPreset::Custom => "Custom (Manual)",
        }
    }

    pub fn spec(self) -> Option<PresetSpec> {
        match self {
            QualityPreset::LegacyLowSpec => Some(PresetSpec {
                preferred_codec: VideoCodec::H264,
                fps: 60,
                bitrate_mbps_1080p60: 12,
            }),
            QualityPreset::Balanced => Some(PresetSpec {
                preferred_codec: VideoCodec::Hevc,
                fps: 60,
                bitrate_mbps_1080p60: 20,
            }),
            QualityPreset::UltraLowLatency => Some(PresetSpec {
                preferred_codec: VideoCodec::Av1,
                fps: 120,
                bitrate_mbps_1080p60: 40,
            }),
            QualityPreset::Auto | QualityPreset::Custom => None,
        }
    }

    /// Resolve concrete (codec, fps, bitrate) for a preset given available hardware codecs and screen mode.
    pub fn resolve(
        self,
        available_codecs: &[VideoCodec],
        width: u32,
        height: u32,
        client_refresh_hz: u32,
        manual_codec: VideoCodec,
        manual_fps: u32,
        manual_bitrate: u32,
    ) -> (VideoCodec, u32, u32) {
        let pick_best = |candidates: &[VideoCodec]| -> VideoCodec {
            candidates
                .iter()
                .find(|c| available_codecs.contains(c))
                .copied()
                .unwrap_or(VideoCodec::H264)
        };
        let hz = if client_refresh_hz >= MIN_FPS {
            client_refresh_hz.min(MAX_FPS)
        } else {
            60
        };
        match self {
            QualityPreset::Custom => {
                let codec = if manual_codec != VideoCodec::Auto
                    && available_codecs.contains(&manual_codec)
                {
                    manual_codec
                } else {
                    pick_best(&[VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264])
                };
                let fps = manual_fps.clamp(MIN_FPS, MAX_FPS);
                let bitrate = manual_bitrate.clamp(MIN_BITRATE_MBPS, MAX_BITRATE_MBPS);
                (codec, fps, bitrate)
            }
            QualityPreset::Auto => {
                let codec = pick_best(&[VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264]);
                let fps = clamp_nearest_fps(hz);
                let bitrate = recommended_bitrate_mbps(width, height, fps, codec);
                (codec, fps, bitrate)
            }
            QualityPreset::LegacyLowSpec => {
                let codec = pick_best(&[VideoCodec::H264]);
                let fps = 60.min(hz).max(30);
                let bitrate = recommended_bitrate_mbps_with_base(width, height, fps, codec, 12.0);
                (codec, fps, bitrate)
            }
            QualityPreset::Balanced => {
                let codec = pick_best(&[VideoCodec::Hevc, VideoCodec::H264]);
                let fps = 60.min(hz).max(30);
                let bitrate = recommended_bitrate_mbps_with_base(width, height, fps, codec, 22.0);
                (codec, fps, bitrate)
            }
            QualityPreset::UltraLowLatency => {
                let codec = pick_best(&[VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264]);
                let fps = if hz >= 120 { clamp_nearest_fps(hz) } else { 120.max(hz) };
                let bitrate = recommended_bitrate_mbps_with_base(width, height, fps, codec, 32.0);
                (codec, fps, bitrate)
            }
        }
    }
}

/// Round a monitor refresh rate down to a sane streaming FPS target within protocol bounds.
pub fn clamp_nearest_fps(hz: u32) -> u32 {
    if hz >= 140 {
        144
    } else if hz >= 115 {
        120
    } else if hz >= 85 {
        90
    } else if hz >= 55 {
        60
    } else {
        30
    }
}

/// Compute a balanced bitrate (Mbps) for a given resolution, FPS, and codec.
pub fn recommended_bitrate_mbps(width: u32, height: u32, fps: u32, codec: VideoCodec) -> u32 {
    // 1080p60 H.264 baseline = 18 Mbps (HEVC ~13 Mbps, AV1 ~10 Mbps).
    recommended_bitrate_mbps_with_base(width, height, fps, codec, 18.0)
}

fn recommended_bitrate_mbps_with_base(
    width: u32,
    height: u32,
    fps: u32,
    codec: VideoCodec,
    base_1080p60_h264: f64,
) -> u32 {
    let w = width.clamp(MIN_RESOLUTION_WIDTH, MAX_RESOLUTION_WIDTH) as f64;
    let h = height.clamp(MIN_RESOLUTION_HEIGHT, MAX_RESOLUTION_HEIGHT) as f64;
    let f = fps.clamp(MIN_FPS, MAX_FPS) as f64;
    let ref_rate = 1920.0 * 1080.0 * 60.0;
    let rate_ratio = (w * h * f) / ref_rate;
    // Sub-linear scaling keeps 4K120 reasonable instead of exploding to 200+ Mbps.
    let scaled = base_1080p60_h264 * rate_ratio.powf(0.75) * codec.bitrate_efficiency();
    (scaled.round() as u32).clamp(MIN_BITRATE_MBPS, MAX_BITRATE_MBPS)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairedClientRecord {
    pub client_id: String,
    pub name: String,
    pub token: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HostConfig {
    pub bind_ip: String,
    pub port: u16,
    pub fps: u32,
    pub bitrate_mbps: u32,
    pub preferred_codec: VideoCodec,
    pub quality_preset: QualityPreset,
    /// Upper safety cap enforced by host regardless of client request.
    pub max_fps: u32,
    pub max_bitrate_mbps: u32,
    pub display_index: u32,
    /// Use SudoVDA virtual display when installed to dynamically match the client's screen.
    pub use_virtual_display: bool,
    /// Fallback: temporarily change the selected physical monitor's resolution to match client.
    pub allow_physical_res_change: bool,
    /// Optional opt-in: disable Windows UAC Secure Desktop dimming (off by default for security).
    pub disable_uac_secure_desktop: bool,
    pub audio_device: String,
    pub mic_device: String,
    pub no_mic: bool,
    pub paired_clients: Vec<PairedClientRecord>,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            bind_ip: "0.0.0.0".to_string(),
            port: 9870,
            fps: 60,
            bitrate_mbps: 20,
            preferred_codec: VideoCodec::Auto,
            quality_preset: QualityPreset::Auto,
            max_fps: 144,
            max_bitrate_mbps: MAX_BITRATE_MBPS,
            display_index: 0,
            use_virtual_display: true,
            allow_physical_res_change: false,
            disable_uac_secure_desktop: false,
            audio_device: "auto".to_string(),
            mic_device: "CABLE Input".to_string(),
            no_mic: false,
            paired_clients: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedHostProfile {
    pub id: String,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub client_id: Option<String>,
    pub secret: String,
    pub preferred_codec: VideoCodec,
    pub quality_preset: QualityPreset,
    pub resolution_mode: ResolutionMode,
    pub custom_width: u32,
    pub custom_height: u32,
    pub fps: u32,
    pub bitrate_mbps: u32,
    pub windowed: bool,
}

impl Default for SavedHostProfile {
    fn default() -> Self {
        Self {
            id: "default".to_string(),
            name: "My Gaming PC".to_string(),
            address: "127.0.0.1".to_string(),
            port: 9870,
            client_id: None,
            secret: String::new(),
            preferred_codec: VideoCodec::Auto,
            quality_preset: QualityPreset::Auto,
            resolution_mode: ResolutionMode::MatchClient,
            custom_width: 1920,
            custom_height: 1080,
            fps: 60,
            bitrate_mbps: 20,
            windowed: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientConfig {
    pub device_name: String,
    pub hosts: Vec<SavedHostProfile>,
    pub selected_host_id: Option<String>,
    pub output_audio_device: String,
    pub input_mic_device: String,
    pub auto_switch_audio: bool,
    pub no_mic: bool,
    pub keyboard_grab: bool,
    pub relative_mouse: bool,
    pub force_software_decode: bool,
}

impl Default for ClientConfig {
    fn default() -> Self {
        let hostname = std::env::var("HOSTNAME")
            .or_else(|_| std::env::var("COMPUTERNAME"))
            .unwrap_or_else(|_| "TurboStream-Client".to_string());
        Self {
            device_name: hostname,
            hosts: Vec::new(),
            selected_host_id: None,
            output_audio_device: "auto".to_string(),
            input_mic_device: "auto".to_string(),
            auto_switch_audio: true,
            no_mic: false,
            keyboard_grab: true,
            relative_mouse: true,
            force_software_decode: false,
        }
    }
}

pub fn host_config_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        PathBuf::from(r"C:\ProgramData\TurboStream")
    }
    #[cfg(not(target_os = "windows"))]
    {
        client_config_dir()
    }
}

pub fn host_config_path() -> PathBuf {
    host_config_dir().join("host.toml")
}

pub fn client_config_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("TurboStream");
        }
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        return PathBuf::from(home).join(".config").join("turbostream");
    }
    if let Some(dirs) = directories::ProjectDirs::from("io", "turbostream", "TurboStream") {
        return dirs.config_dir().to_path_buf();
    }
    PathBuf::from(".")
}

pub fn client_config_path() -> PathBuf {
    client_config_dir().join("client.toml")
}

pub fn load_host_config() -> HostConfig {
    let path = host_config_path();
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if let Ok(cfg) = toml::from_str::<HostConfig>(&raw) {
            return cfg;
        }
    }
    HostConfig::default()
}

pub fn save_host_config(cfg: &HostConfig) -> anyhow::Result<()> {
    let dir = host_config_dir();
    std::fs::create_dir_all(&dir)?;
    let serialized = toml::to_string_pretty(cfg)?;
    std::fs::write(host_config_path(), serialized)?;
    Ok(())
}

pub fn load_client_config() -> ClientConfig {
    let path = client_config_path();
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if let Ok(cfg) = toml::from_str::<ClientConfig>(&raw) {
            return cfg;
        }
    }
    ClientConfig::default()
}

pub fn save_client_config(cfg: &ClientConfig) -> anyhow::Result<()> {
    let dir = client_config_dir();
    std::fs::create_dir_all(&dir)?;
    let serialized = toml::to_string_pretty(cfg)?;
    std::fs::write(client_config_path(), serialized)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(client_config_path(), std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}
