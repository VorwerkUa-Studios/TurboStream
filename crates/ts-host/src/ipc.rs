use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
use ts_protocol::{HostConfig, VideoCodec};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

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

pub fn create_restricted_pipe_server(first_instance: bool) -> Result<NamedPipeServer> {
    let mut opts = ServerOptions::new();
    opts.first_pipe_instance(first_instance);

    // Restrict pipe access strictly to SYSTEM (SY) and Built-in Administrators (BA)
    let sddl: Vec<u16> = "D:(A;;GA;;;SY)(A;;GA;;;BA)\0"
        .encode_utf16()
        .collect();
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
    let mut client = ClientOptions::new().open(HOST_PIPE_NAME)?;
    write_ipc(&mut client, &req).await?;
    read_ipc(&mut client).await
}
