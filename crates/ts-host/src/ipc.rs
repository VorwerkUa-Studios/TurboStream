use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
use ts_protocol::{HostConfig, VideoCodec};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_USER,
};
use windows::Win32::System::RemoteDesktop::{WTSGetActiveConsoleSessionId, WTSQueryUserToken};

pub const HOST_PIPE_NAME: &str = r"\\.\pipe\TurboStreamHostIpc";
const MAX_IPC_MSG: usize = 65536;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostRuntimeStatus {
    pub running_as_system: bool,
    pub is_elevated: bool,
    pub active_client: Option<ActiveClientInfo>,
    pub active_pin: Option<String>,
    pub pin_ttl_secs: u64,
    pub supported_codecs: Vec<VideoCodec>,
    pub encoder_backend: String,
    #[serde(default)]
    pub sudovda_available: bool,
    pub displays: Vec<DisplayEntry>,
    pub audio_outputs: Vec<String>,
    pub config: HostConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveClientInfo {
    pub label: String,
    pub ip: String,
    pub codec: VideoCodec,
    pub fps: u32,
    pub bitrate_mbps: u32,
    pub resolution: String,
    #[serde(default)]
    pub using_virtual_display: bool,
    #[serde(default)]
    pub actual_fps: u32,
    #[serde(default)]
    pub nacks_per_sec: u32,
    #[serde(default)]
    pub idrs_total: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayEntry {
    pub index: u32,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum IpcRequest {
    GetStatus,
    GeneratePin,
    UpdateConfig(HostConfig),
    RevokeClient(String),
    DisconnectClient,
    GetFallbackSecret,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum IpcResponse {
    Status(HostRuntimeStatus),
    PinGenerated { pin: String, ttl_secs: u64 },
    FallbackSecret(String),
    Ok,
    Error(String),
}

fn active_console_user_sid_string() -> Option<String> {
    unsafe {
        let session_id = WTSGetActiveConsoleSessionId();
        if session_id == 0xFFFFFFFF {
            return None;
        }
        let mut user_token = HANDLE::default();
        if WTSQueryUserToken(session_id, &mut user_token).is_err() {
            return None;
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(user_token, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            let _ = CloseHandle(user_token);
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            user_token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
        .is_ok();
        let _ = CloseHandle(user_token);
        if !ok {
            return None;
        }

        let token_user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut sid_pwstr = PWSTR::null();
        if ConvertSidToStringSidW(token_user.User.Sid, &mut sid_pwstr).is_err() {
            return None;
        }
        let sid_str = sid_pwstr.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(sid_pwstr.0.cast())));
        sid_str
    }
}

pub fn create_restricted_pipe_server(first_instance: bool) -> Result<NamedPipeServer> {
    let mut opts = ServerOptions::new();
    opts.first_pipe_instance(first_instance);

    // Allow SYSTEM (SY), Administrators (BA), and the active interactive console user SID
    // (so non-elevated Host GUI opened from Start Menu / Desktop can control the service without UAC).
    let mut sddl_str = String::from("D:(A;;GA;;;SY)(A;;GA;;;BA)");
    if let Some(user_sid) = active_console_user_sid_string() {
        sddl_str.push_str(&format!("(A;;GA;;;{})", user_sid));
    }
    sddl_str.push('\0');

    let sddl: Vec<u16> = sddl_str.encode_utf16().collect();
    let mut sd = PSECURITY_DESCRIPTOR::default();

    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .is_ok()
        {
            let mut sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                bInheritHandle: false.into(),
            };
            let res = opts.create_with_security_attributes_raw(
                HOST_PIPE_NAME,
                (&mut sa as *mut SECURITY_ATTRIBUTES).cast(),
            );
            let _ = LocalFree(Some(HLOCAL(sd.0)));
            return res.map_err(|e| anyhow!("Failed to create secure named pipe: {}", e));
        }
    }

    opts.create(HOST_PIPE_NAME)
        .map_err(|e| anyhow!("Failed to create named pipe: {}", e))
}

pub async fn write_ipc<W: AsyncWriteExt + Unpin, T: Serialize>(w: &mut W, msg: &T) -> Result<()> {
    let bytes = bincode::serialize(msg)?;
    if bytes.len() > MAX_IPC_MSG {
        return Err(anyhow!("IPC message too large"));
    }
    w.write_all(&(bytes.len() as u32).to_le_bytes()).await?;
    w.write_all(&bytes).await?;
    Ok(())
}

pub async fn read_ipc<R: AsyncReadExt + Unpin, T: for<'de> Deserialize<'de>>(r: &mut R) -> Result<T> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf).await?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_IPC_MSG {
        return Err(anyhow!("Invalid IPC frame length"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(bincode::deserialize(&buf)?)
}

pub async fn send_ipc_request(req: IpcRequest) -> Result<IpcResponse> {
    let mut last_err = None;
    for _ in 0..5 {
        match ClientOptions::new().open(HOST_PIPE_NAME) {
            Ok(mut client) => {
                write_ipc(&mut client, &req).await?;
                return read_ipc(&mut client).await;
            }
            Err(e) if e.raw_os_error() == Some(231) => {
                // ERROR_PIPE_BUSY: wait briefly and retry
                last_err = Some(e);
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(anyhow!(
        "Named pipe busy: {}",
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}
