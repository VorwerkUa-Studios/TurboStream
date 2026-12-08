use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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
            VideoCodec::Auto => "Auto",
            VideoCodec::Av1 => "AV1",
            VideoCodec::Hevc => "HEVC (H.265)",
            VideoCodec::H264 => "H.264",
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

impl QualityPreset {
    pub fn as_str(&self) -> &'static str {
        match self {
            QualityPreset::Auto => "Auto (Hardware Detect)",
            QualityPreset::LegacyLowSpec => "Legacy (H.264, 12 Mbps, 60 fps)",
            QualityPreset::Balanced => "Balanced (HEVC, 20 Mbps, 60 fps)",
            QualityPreset::UltraLowLatency => "Ultra (AV1/HEVC, 35 Mbps, 120 fps)",
            QualityPreset::Custom => "Custom",
        }
    }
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
    pub display_index: u32,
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
            bitrate_mbps: 15,
            preferred_codec: VideoCodec::Auto,
            quality_preset: QualityPreset::Auto,
            display_index: 0,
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
            fps: 60,
            bitrate_mbps: 15,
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
