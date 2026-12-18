use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use tracing::{info, warn};
use windows::core::PCWSTR;
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_FULLSCREEN, DEVMODEW,
    DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH,
    ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE,
};

// ============================================================================
// SudoVDA (SudoMaker Virtual Display Adapter) IOCTL Protocol
// Matches Common/Include/sudovda-ioctl.h (MIT/CC0)
// ============================================================================

const FILE_DEVICE_UNKNOWN: u32 = 0x22;
const METHOD_BUFFERED: u32 = 0;
const FILE_ANY_ACCESS: u32 = 0;

const fn ctl_code(device_type: u32, function: u32, method: u32, access: u32) -> u32 {
    (device_type << 16) | (access << 14) | (function << 2) | method
}

const IOCTL_ADD_VIRTUAL_DISPLAY: u32 = ctl_code(FILE_DEVICE_UNKNOWN, 0x800, METHOD_BUFFERED, FILE_ANY_ACCESS);
const IOCTL_REMOVE_VIRTUAL_DISPLAY: u32 = ctl_code(FILE_DEVICE_UNKNOWN, 0x801, METHOD_BUFFERED, FILE_ANY_ACCESS);
const IOCTL_DRIVER_PING: u32 = ctl_code(FILE_DEVICE_UNKNOWN, 0x888, METHOD_BUFFERED, FILE_ANY_ACCESS);
const IOCTL_GET_PROTOCOL_VERSION: u32 = ctl_code(FILE_DEVICE_UNKNOWN, 0x8FF, METHOD_BUFFERED, FILE_ANY_ACCESS);

const EXPECTED_MAJOR_VERSION: u8 = 0;
const EXPECTED_MINOR_VERSION: u8 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct RawGuid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct RawLuid {
    low_part: u32,
    high_part: i32,
}

// {e5bcc234-1e0c-418a-a0d4-ef8b7501414d}
const SUDOVDA_INTERFACE_GUID: RawGuid = RawGuid {
    data1: 0xe5bcc234,
    data2: 0x1e0c,
    data3: 0x418a,
    data4: [0xa0, 0xd4, 0xef, 0x8b, 0x75, 0x01, 0x41, 0x4d],
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct SudoVdaProtocolVersion {
    major: u8,
    minor: u8,
    incremental: u8,
    test_build: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtualDisplayAddParams {
    width: u32,
    height: u32,
    refresh_rate: u32,
    monitor_guid: RawGuid,
    device_name: [u8; 14],
    serial_number: [u8; 14],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VirtualDisplayAddOut {
    adapter_luid: RawLuid,
    target_id: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtualDisplayRemoveParams {
    monitor_guid: RawGuid,
}

#[repr(C)]
struct SpDeviceInterfaceData {
    cb_size: u32,
    interface_class_guid: RawGuid,
    flags: u32,
    reserved: usize,
}

const DIGCF_PRESENT: u32 = 0x0000_0002;
const DIGCF_DEVICEINTERFACE: u32 = 0x0000_0010;
const INVALID_HANDLE_VALUE: isize = -1;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;

#[link(name = "setupapi")]
unsafe extern "system" {
    fn SetupDiGetClassDevsW(
        class_guid: *const RawGuid,
        enumerator: *const u16,
        hwnd_parent: isize,
        flags: u32,
    ) -> isize;
    fn SetupDiEnumDeviceInterfaces(
        device_info_set: isize,
        device_info_data: *const c_void,
        interface_class_guid: *const RawGuid,
        member_index: u32,
        device_interface_data: *mut SpDeviceInterfaceData,
    ) -> i32;
    fn SetupDiGetDeviceInterfaceDetailW(
        device_info_set: isize,
        device_interface_data: *mut SpDeviceInterfaceData,
        device_interface_detail_data: *mut c_void,
        device_interface_detail_data_size: u32,
        required_size: *mut u32,
        device_info_data: *mut c_void,
    ) -> i32;
    fn SetupDiDestroyDeviceInfoList(device_info_set: isize) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(
        file_name: *const u16,
        desired_access: u32,
        share_mode: u32,
        security_attributes: *const c_void,
        creation_disposition: u32,
        flags_and_attributes: u32,
        template_file: isize,
    ) -> isize;
    fn DeviceIoControl(
        device: isize,
        io_control_code: u32,
        in_buffer: *const c_void,
        in_buffer_size: u32,
        out_buffer: *mut c_void,
        out_buffer_size: u32,
        bytes_returned: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(handle: isize) -> i32;
}

fn open_sudovda_device() -> Option<isize> {
    unsafe {
        let info_set = SetupDiGetClassDevsW(
            &SUDOVDA_INTERFACE_GUID,
            std::ptr::null(),
            0,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if info_set == INVALID_HANDLE_VALUE || info_set == 0 {
            return None;
        }

        let mut handle = INVALID_HANDLE_VALUE;
        let mut idx = 0u32;
        loop {
            let mut iface_data = SpDeviceInterfaceData {
                cb_size: std::mem::size_of::<SpDeviceInterfaceData>() as u32,
                interface_class_guid: RawGuid::default(),
                flags: 0,
                reserved: 0,
            };
            if SetupDiEnumDeviceInterfaces(
                info_set,
                std::ptr::null(),
                &SUDOVDA_INTERFACE_GUID,
                idx,
                &mut iface_data,
            ) == 0
            {
                break;
            }
            idx += 1;

            let mut required: u32 = 0;
            SetupDiGetDeviceInterfaceDetailW(
                info_set,
                &mut iface_data,
                std::ptr::null_mut(),
                0,
                &mut required,
                std::ptr::null_mut(),
            );
            if required < 8 {
                continue;
            }

            let mut buf = vec![0u8; required as usize];
            // On x64 Windows, sizeof(SP_DEVICE_INTERFACE_DETAIL_DATA_W) is 8.
            let cb_size: u32 = if std::mem::size_of::<usize>() == 8 { 8 } else { 6 };
            buf[0..4].copy_from_slice(&cb_size.to_le_bytes());

            if SetupDiGetDeviceInterfaceDetailW(
                info_set,
                &mut iface_data,
                buf.as_mut_ptr().cast(),
                required,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ) != 0
            {
                let path_ptr = buf.as_ptr().add(4) as *const u16;
                let h = CreateFileW(
                    path_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    0,
                );
                if h != INVALID_HANDLE_VALUE && h != 0 {
                    handle = h;
                    break;
                }
            }
        }

        SetupDiDestroyDeviceInfoList(info_set);
        if handle != INVALID_HANDLE_VALUE && handle != 0 {
            Some(handle)
        } else {
            None
        }
    }
}

fn check_protocol_compatible(handle: isize) -> bool {
    let mut ver = SudoVdaProtocolVersion::default();
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_GET_PROTOCOL_VERSION,
            std::ptr::null(),
            0,
            (&mut ver as *mut SudoVdaProtocolVersion).cast(),
            std::mem::size_of::<SudoVdaProtocolVersion>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        ) != 0
    };
    if !ok {
        return false;
    }
    ver.major == EXPECTED_MAJOR_VERSION && ver.minor >= EXPECTED_MINOR_VERSION
}

/// Returns true if SudoVDA virtual display driver is installed, running, and compatible.
pub fn is_sudovda_available() -> bool {
    let Some(h) = open_sudovda_device() else {
        return false;
    };
    let ok = check_protocol_compatible(h);
    unsafe {
        CloseHandle(h);
    }
    ok
}

fn random_guid() -> RawGuid {
    let bytes = ts_protocol::crypto::random_bytes::<16>().unwrap_or([
        0x54, 0x53, 0x56, 0x44, 0x01, 0x02, 0x40, 0x00, 0x80, 0x00, 0xde, 0xad, 0xbe, 0xef, 0x00,
        0x01,
    ]);
    let mut data4 = [0u8; 8];
    data4.copy_from_slice(&bytes[8..16]);
    RawGuid {
        data1: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        data2: u16::from_le_bytes([bytes[4], bytes[5]]),
        data3: (u16::from_le_bytes([bytes[6], bytes[7]]) & 0x0fff) | 0x4000,
        data4,
    }
}

fn copy_fixed_ascii<const N: usize>(s: &str) -> [u8; N] {
    let mut out = [0u8; N];
    let bytes = s.as_bytes();
    let len = bytes.len().min(N.saturating_sub(1));
    out[..len].copy_from_slice(&bytes[..len]);
    out
}

fn find_gdi_name_for_target(out: &VirtualDisplayAddOut) -> Option<String> {
    unsafe {
        for _ in 0..4 {
            let mut path_count = 0u32;
            let mut mode_count = 0u32;
            if GetDisplayConfigBufferSizes(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                &mut mode_count,
            ) != NO_ERROR
            {
                return None;
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
            let status = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            );
            if status == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if status != NO_ERROR {
                return None;
            }
            paths.truncate(path_count as usize);

            for p in &paths {
                if p.targetInfo.id == out.target_id
                    && p.targetInfo.adapterId.LowPart == out.adapter_luid.low_part
                    && p.targetInfo.adapterId.HighPart == out.adapter_luid.high_part
                {
                    let mut source_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                            size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                            adapterId: p.sourceInfo.adapterId,
                            id: p.sourceInfo.id,
                        },
                        ..Default::default()
                    };
                    if DisplayConfigGetDeviceInfo(&mut source_name.header) == 0 {
                        let name = String::from_utf16_lossy(&source_name.viewGdiDeviceName)
                            .trim_matches('\0')
                            .to_string();
                        if !name.is_empty() {
                            return Some(name);
                        }
                    }
                }
            }
            return None;
        }
        None
    }
}

fn find_dxgi_index_by_name(target_gdi_name: &str) -> Option<u32> {
    crate::video::capture::list_displays()
        .into_iter()
        .find(|d| d.name.eq_ignore_ascii_case(target_gdi_name))
        .map(|d| d.index)
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Active display adjustment for a streaming session.
/// Automatically removes the SudoVDA virtual monitor or restores the physical monitor on drop.
pub struct ActiveDisplayGuard {
    pub display_index: u32,
    pub width: u32,
    pub height: u32,
    pub is_virtual: bool,
    inner: DisplayGuardInner,
}

enum DisplayGuardInner {
    None,
    SudoVda {
        handle: isize,
        monitor_guid: RawGuid,
        stop_ping: Arc<AtomicBool>,
        ping_thread: Option<JoinHandle<()>>,
    },
    PhysicalMode {
        device_name: Vec<u16>,
        original_mode: DEVMODEW,
    },
}

impl Drop for ActiveDisplayGuard {
    fn drop(&mut self) {
        match &mut self.inner {
            DisplayGuardInner::None => {}
            DisplayGuardInner::SudoVda {
                handle,
                monitor_guid,
                stop_ping,
                ping_thread,
            } => {
                stop_ping.store(true, Ordering::SeqCst);
                if let Some(t) = ping_thread.take() {
                    let _ = t.join();
                }
                let params = VirtualDisplayRemoveParams {
                    monitor_guid: *monitor_guid,
                };
                let mut returned = 0u32;
                let ok = unsafe {
                    DeviceIoControl(
                        *handle,
                        IOCTL_REMOVE_VIRTUAL_DISPLAY,
                        (&params as *const VirtualDisplayRemoveParams).cast(),
                        std::mem::size_of::<VirtualDisplayRemoveParams>() as u32,
                        std::ptr::null_mut(),
                        0,
                        &mut returned,
                        std::ptr::null_mut(),
                    ) != 0
                };
                unsafe {
                    CloseHandle(*handle);
                }
                if ok {
                    info!("SudoVDA virtual monitor removed cleanly.");
                } else {
                    warn!("Failed to remove SudoVDA virtual monitor (watchdog will clean it up).");
                }
            }
            DisplayGuardInner::PhysicalMode {
                device_name,
                original_mode,
            } => {
                let res = unsafe {
                    ChangeDisplaySettingsExW(
                        PCWSTR(device_name.as_ptr()),
                        Some(original_mode),
                        None,
                        CDS_FULLSCREEN,
                        None,
                    )
                };
                if res == DISP_CHANGE_SUCCESSFUL {
                    info!("Restored host physical display resolution.");
                } else {
                    warn!("Failed to restore host display mode (code={}).", res.0);
                }
            }
        }
    }
}

/// Try to create a dynamic SudoVDA virtual monitor matching `width x height @ refresh_hz`.
fn try_create_sudovda_display(
    width: u32,
    height: u32,
    refresh_hz: u32,
) -> Option<ActiveDisplayGuard> {
    let handle = open_sudovda_device()?;
    if !check_protocol_compatible(handle) {
        warn!("SudoVDA detected, but protocol version is incompatible (expected 0.2.x+).");
        unsafe {
            CloseHandle(handle);
        }
        return None;
    }

    let monitor_guid = random_guid();
    let hz = refresh_hz.clamp(30, 500);
    let params = VirtualDisplayAddParams {
        width,
        height,
        refresh_rate: hz,
        monitor_guid,
        device_name: copy_fixed_ascii("TurboStream"),
        serial_number: copy_fixed_ascii("TS-VDISP-001"),
    };
    let mut out = VirtualDisplayAddOut::default();
    let mut returned = 0u32;

    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_ADD_VIRTUAL_DISPLAY,
            (&params as *const VirtualDisplayAddParams).cast(),
            std::mem::size_of::<VirtualDisplayAddParams>() as u32,
            (&mut out as *mut VirtualDisplayAddOut).cast(),
            std::mem::size_of::<VirtualDisplayAddOut>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        ) != 0
    };

    if !ok {
        warn!("SudoVDA IOCTL_ADD_VIRTUAL_DISPLAY failed for {}x{}@{}Hz.", width, height, hz);
        unsafe {
            CloseHandle(handle);
        }
        return None;
    }

    // Start watchdog ping thread immediately so SudoVDA keeps the virtual monitor alive.
    let stop_ping = Arc::new(AtomicBool::new(false));
    let stop_bg = stop_ping.clone();
    let ping_thread = std::thread::Builder::new()
        .name("ts-sudovda-ping".into())
        .spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                let mut ret = 0u32;
                unsafe {
                    DeviceIoControl(
                        handle,
                        IOCTL_DRIVER_PING,
                        std::ptr::null(),
                        0,
                        std::ptr::null_mut(),
                        0,
                        &mut ret,
                        std::ptr::null_mut(),
                    );
                }
                std::thread::sleep(Duration::from_millis(1000));
            }
        })
        .ok();

    // Give Windows Display Manager a moment to register the new output and resolve its DXGI index.
    let mut resolved_index = None;
    for _ in 0..20 {
        if let Some(gdi_name) = find_gdi_name_for_target(&out) {
            if let Some(idx) = find_dxgi_index_by_name(&gdi_name) {
                info!(
                    "SudoVDA virtual display active: {} (DXGI #{}) at {}x{}@{}Hz",
                    gdi_name, idx, width, height, hz
                );
                resolved_index = Some(idx);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    let mut guard = ActiveDisplayGuard {
        display_index: resolved_index.unwrap_or(0),
        width,
        height,
        is_virtual: true,
        inner: DisplayGuardInner::SudoVda {
            handle,
            monitor_guid,
            stop_ping,
            ping_thread,
        },
    };

    if resolved_index.is_none() {
        warn!("SudoVDA created display but DXGI output did not appear in time; removing.");
        drop(guard);
        return None;
    }

    // Keep guard active even if unused fields warning appears.
    guard.width = width;
    Some(guard)
}

/// Fallback: temporarily switch the selected physical monitor to the closest supported mode
/// matching `width x height @ refresh_hz`, restoring its original mode on disconnect.
fn try_match_physical_display(
    display_index: u32,
    width: u32,
    height: u32,
    refresh_hz: u32,
) -> Option<ActiveDisplayGuard> {
    let displays = crate::video::capture::list_displays();
    let target = displays
        .iter()
        .find(|d| d.index == display_index)
        .or_else(|| displays.first())?;

    if target.width == width && target.height == height {
        return None;
    }

    let dev_wide = to_wide_null(&target.name);
    let mut orig_mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    if !unsafe {
        EnumDisplaySettingsW(PCWSTR(dev_wide.as_ptr()), ENUM_CURRENT_SETTINGS, &mut orig_mode)
    }
    .as_bool()
    {
        return None;
    }

    // Find a mode matching exact width x height (preferring refresh_hz, or closest higher/equal Hz).
    let mut best_mode: Option<DEVMODEW> = None;
    let mut best_hz_diff = u32::MAX;
    let mut mode_idx = 0u32;
    loop {
        let mut candidate = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        let ok = unsafe {
            EnumDisplaySettingsW(
                PCWSTR(dev_wide.as_ptr()),
                ENUM_DISPLAY_SETTINGS_MODE(mode_idx),
                &mut candidate,
            )
        }
        .as_bool();
        if !ok {
            break;
        }
        mode_idx += 1;

        if candidate.dmPelsWidth == width && candidate.dmPelsHeight == height {
            let hz_diff = candidate.dmDisplayFrequency.abs_diff(refresh_hz);
            if hz_diff < best_hz_diff {
                best_hz_diff = hz_diff;
                best_mode = Some(candidate);
            }
        }
    }

    let mut chosen = best_mode?;
    chosen.dmFields |= DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;

    let status = unsafe {
        ChangeDisplaySettingsExW(
            PCWSTR(dev_wide.as_ptr()),
            Some(&chosen),
            None,
            CDS_FULLSCREEN,
            None,
        )
    };
    if status != DISP_CHANGE_SUCCESSFUL {
        warn!(
            "Failed to switch physical display {} to {}x{}@{}Hz (code={}).",
            target.name, width, height, chosen.dmDisplayFrequency, status.0
        );
        return None;
    }

    info!(
        "Switched physical display {} to {}x{}@{}Hz (will restore on disconnect).",
        target.name, width, height, chosen.dmDisplayFrequency
    );

    Some(ActiveDisplayGuard {
        display_index: target.index,
        width,
        height,
        is_virtual: false,
        inner: DisplayGuardInner::PhysicalMode {
            device_name: dev_wide,
            original_mode: orig_mode,
        },
    })
}

/// Prepare the host display for an incoming client session.
/// Priority:
/// 1. SudoVDA dynamic virtual display (if enabled & installed)
/// 2. Temporary physical monitor resolution change (if explicitly allowed in host settings)
/// 3. Keep host native resolution untouched
pub fn prepare_session_display(
    configured_display_index: u32,
    use_virtual_display: bool,
    allow_physical_res_change: bool,
    match_resolution: bool,
    req_width: u32,
    req_height: u32,
    req_refresh_hz: u32,
) -> ActiveDisplayGuard {
    let displays = crate::video::capture::list_displays();
    let fallback = displays
        .iter()
        .find(|d| d.index == configured_display_index)
        .or_else(|| displays.first());
    let (native_idx, native_w, native_h) = fallback
        .map(|d| (d.index, d.width, d.height))
        .unwrap_or((configured_display_index, 1920, 1080));

    if match_resolution && req_width >= 640 && req_height >= 480 {
        let hz = req_refresh_hz.clamp(30, 240);
        if use_virtual_display {
            if let Some(guard) = try_create_sudovda_display(req_width, req_height, hz) {
                return guard;
            }
        }
        if allow_physical_res_change {
            if let Some(guard) = try_match_physical_display(native_idx, req_width, req_height, hz) {
                return guard;
            }
        }
    }

    ActiveDisplayGuard {
        display_index: native_idx,
        width: native_w,
        height: native_h,
        is_virtual: false,
        inner: DisplayGuardInner::None,
    }
}
