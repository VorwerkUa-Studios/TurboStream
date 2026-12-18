use anyhow::{anyhow, Result};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, WAIT_OBJECT_0};
use windows::Win32::Security::{
    AdjustTokenPrivileges, AllocateAndInitializeSid, CheckTokenMembership, DuplicateTokenEx,
    FreeSid, GetTokenInformation, LookupPrivilegeValueW, SecurityIdentification,
    SetTokenInformation, TokenElevation, TokenSessionId, LUID_AND_ATTRIBUTES, PSID,
    SECURITY_NT_AUTHORITY, SE_PRIVILEGE_ENABLED, TOKEN_ALL_ACCESS, TOKEN_ELEVATION,
    TOKEN_PRIVILEGES, TOKEN_QUERY, TokenPrimary,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SetServiceStatus, StartServiceCtrlDispatcherW,
    SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_CONTROL_INTERROGATE,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_START_PENDING,
    SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOPPED, SERVICE_STOP_PENDING,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
};
use windows::Win32::System::Threading::{
    CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, OpenProcessToken,
    TerminateProcess, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT,
    PROCESS_INFORMATION, STARTUPINFOW,
};

pub const SERVICE_NAME: &str = "TurboStreamHost";
pub const PROGRAM_FILES_DIR: &str = r"C:\Program Files\TurboStream";
pub const INSTALLED_EXE_PATH: &str = r"C:\Program Files\TurboStream\ts-host.exe";

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static WORKER_ARGS: OnceLock<Vec<String>> = OnceLock::new();
static mut STATUS_HANDLE: SERVICE_STATUS_HANDLE = SERVICE_STATUS_HANDLE(std::ptr::null_mut());

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Returns true if the current process has Administrator elevation (or SYSTEM).
pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut std::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// Returns true if the current process runs as NT AUTHORITY\SYSTEM.
pub fn is_system() -> bool {
    unsafe {
        let mut sid = PSID::default();
        // SECURITY_LOCAL_SYSTEM_RID = 18
        if AllocateAndInitializeSid(&SECURITY_NT_AUTHORITY, 1, 18, 0, 0, 0, 0, 0, 0, 0, &mut sid)
            .is_err()
        {
            return false;
        }
        let mut is_member = windows::core::BOOL(0);
        let ok = CheckTokenMembership(None, sid, &mut is_member).is_ok();
        let _ = FreeSid(sid);
        ok && is_member.as_bool()
    }
}

fn enable_privilege(token: HANDLE, name: &str) {
    unsafe {
        let wide = to_wide_null(name);
        let mut luid = Default::default();
        if LookupPrivilegeValueW(PCWSTR::null(), PCWSTR(wide.as_ptr()), &mut luid).is_ok() {
            let mut tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            let _ = AdjustTokenPrivileges(token, false, Some(&mut tp), 0, None, None);
        }
    }
}

fn report_status(state: u32, exit_code: u32, wait_hint: u32) {
    unsafe {
        let handle = STATUS_HANDLE;
        if handle.0.is_null() {
            return;
        }
        let controls_accepted = if state == SERVICE_START_PENDING.0 {
            0
        } else {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        };
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: windows::Win32::System::Services::SERVICE_STATUS_CURRENT_STATE(state),
            dwControlsAccepted: controls_accepted,
            dwWin32ExitCode: exit_code,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: 0,
            dwWaitHint: wait_hint,
        };
        let _ = SetServiceStatus(handle, &status);
    }
}

unsafe extern "system" fn service_ctrl_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut std::ffi::c_void,
    _context: *mut std::ffi::c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            report_status(SERVICE_STOP_PENDING.0, 0, 5000);
            STOP_REQUESTED.store(true, Ordering::SeqCst);
            0
        }
        SERVICE_CONTROL_INTERROGATE => 0,
        _ => 0,
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let svc_name = to_wide_null(SERVICE_NAME);
    unsafe {
        if let Ok(handle) = RegisterServiceCtrlHandlerExW(
            PCWSTR(svc_name.as_ptr()),
            Some(service_ctrl_handler),
            None,
        ) {
            STATUS_HANDLE = handle;
        } else {
            return;
        }
    }

    report_status(SERVICE_START_PENDING.0, 0, 3000);
    report_status(SERVICE_RUNNING.0, 0, 0);

    service_worker_loop();

    report_status(SERVICE_STOPPED.0, 0, 0);
}

fn quote_win_arg(arg: &str) -> String {
    if !arg.contains(' ') && !arg.contains('\t') && !arg.contains('"') {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(ch);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

fn spawn_session_worker(session_id: u32, extra_args: &[String]) -> Result<(HANDLE, HANDLE)> {
    unsafe {
        let mut proc_token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut proc_token)?;

        enable_privilege(proc_token, "SeTcbPrivilege");
        enable_privilege(proc_token, "SeAssignPrimaryTokenPrivilege");
        enable_privilege(proc_token, "SeIncreaseQuotaPrivilege");

        let mut dup_token = HANDLE::default();
        let dup_res = DuplicateTokenEx(
            proc_token,
            TOKEN_ALL_ACCESS,
            None,
            SecurityIdentification,
            TokenPrimary,
            &mut dup_token,
        );
        let _ = CloseHandle(proc_token);
        dup_res?;

        if let Err(e) = SetTokenInformation(
            dup_token,
            TokenSessionId,
            &session_id as *const u32 as *const std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        ) {
            let _ = CloseHandle(dup_token);
            return Err(anyhow!("SetTokenInformation(TokenSessionId) failed: {}", e));
        }

        let exe_path = std::env::current_exe()?;
        let mut cmd = quote_win_arg(&exe_path.to_string_lossy());
        cmd.push_str(" --worker");
        for a in extra_args {
            cmd.push(' ');
            cmd.push_str(&quote_win_arg(a));
        }
        let mut cmd_wide = to_wide_null(&cmd);
        let mut desktop_wide = to_wide_null(r"winsta0\default");
        let work_dir = exe_path
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| PROGRAM_FILES_DIR.to_string());
        let work_dir_wide = to_wide_null(&work_dir);

        let mut si = STARTUPINFOW::default();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = PWSTR(desktop_wide.as_mut_ptr());

        let mut pi = PROCESS_INFORMATION::default();
        let res = CreateProcessAsUserW(
            Some(dup_token),
            PCWSTR::null(),
            Some(PWSTR(cmd_wide.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            None,
            PCWSTR(work_dir_wide.as_ptr()),
            &si,
            &mut pi,
        );
        let _ = CloseHandle(dup_token);
        res?;

        let _ = CloseHandle(pi.hThread);

        // Bind child to a Job Object with KILL_ON_JOB_CLOSE so stopping the service kills the worker
        let job = CreateJobObjectW(None, PCWSTR::null()).unwrap_or_default();
        if !job.is_invalid() {
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let _ = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            let _ = AssignProcessToJobObject(job, pi.hProcess);
        }

        Ok((pi.hProcess, job))
    }
}

fn service_worker_loop() {
    let args = WORKER_ARGS.get().cloned().unwrap_or_default();
    let mut current_session: Option<u32> = None;
    let mut child: Option<(HANDLE, HANDLE)> = None;

    while !STOP_REQUESTED.load(Ordering::SeqCst) {
        let active_session = unsafe { WTSGetActiveConsoleSessionId() };

        if active_session == 0xFFFFFFFF {
            if let Some((proc_h, job_h)) = child.take() {
                unsafe {
                    let _ = TerminateProcess(proc_h, 0);
                    let _ = CloseHandle(proc_h);
                    if !job_h.is_invalid() {
                        let _ = CloseHandle(job_h);
                    }
                }
                current_session = None;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
            continue;
        }

        // If console session changed, terminate old session worker
        if let Some(prev) = current_session {
            if prev != active_session {
                if let Some((proc_h, job_h)) = child.take() {
                    unsafe {
                        let _ = TerminateProcess(proc_h, 0);
                        let _ = CloseHandle(proc_h);
                        if !job_h.is_invalid() {
                            let _ = CloseHandle(job_h);
                        }
                    }
                }
                current_session = None;
            }
        }

        // Spawn worker in active console session if not running
        if child.is_none() {
            match spawn_session_worker(active_session, &args) {
                Ok(handles) => {
                    current_session = Some(active_session);
                    child = Some(handles);
                }
                Err(_) => {
                    std::thread::sleep(std::time::Duration::from_millis(1000));
                    continue;
                }
            }
        }

        if let Some((proc_h, job_h)) = child {
            let wait = unsafe { WaitForSingleObject(proc_h, 500) };
            if wait == WAIT_OBJECT_0 {
                let mut code = 0u32;
                unsafe {
                    let _ = GetExitCodeProcess(proc_h, &mut code);
                    let _ = CloseHandle(proc_h);
                    if !job_h.is_invalid() {
                        let _ = CloseHandle(job_h);
                    }
                }
                child = None;
                current_session = None;
                if !STOP_REQUESTED.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(1000));
                }
            }
        }
    }

    if let Some((proc_h, job_h)) = child.take() {
        unsafe {
            let _ = TerminateProcess(proc_h, 0);
            let _ = CloseHandle(proc_h);
            if !job_h.is_invalid() {
                let _ = CloseHandle(job_h);
            }
        }
    }
}

pub fn run_service_dispatcher(worker_args: Vec<String>) -> Result<()> {
    let _ = WORKER_ARGS.set(worker_args);
    let mut svc_name = to_wide_null(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(svc_name.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];

    unsafe {
        StartServiceCtrlDispatcherW(table.as_ptr())
            .map_err(|e| anyhow!("StartServiceCtrlDispatcherW failed: {}", e))?;
    }
    Ok(())
}

pub fn install_system_service(in_place: bool) -> Result<PathBuf> {
    use std::process::Command;

    let current_exe = std::env::current_exe()?;
    let target_exe = if in_place {
        current_exe.clone()
    } else {
        std::fs::create_dir_all(PROGRAM_FILES_DIR)?;
        PathBuf::from(INSTALLED_EXE_PATH)
    };

    // Disable failure recovery before stopping so SCM doesn't race-restart during update
    let _ = Command::new("sc")
        .args(["failure", SERVICE_NAME, "reset=", "0", "actions=", ""])
        .output();
    let _ = Command::new("sc").args(["stop", SERVICE_NAME]).output();
    let _ = Command::new("schtasks")
        .args(["/Delete", "/TN", SERVICE_NAME, "/F"])
        .output();

    // Wait up to 5s for service and worker processes to fully stop
    for _ in 0..10 {
        if let Ok(q) = Command::new("sc").args(["query", SERVICE_NAME]).output() {
            let txt = String::from_utf8_lossy(&q.stdout);
            if txt.contains("STOPPED") || !q.status.success() {
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }

    if current_exe != target_exe {
        std::fs::copy(&current_exe, &target_exe)?;
    }

    // Remove existing service definition cleanly if present
    let _ = Command::new("sc").args(["delete", SERVICE_NAME]).output();
    std::thread::sleep(std::time::Duration::from_millis(800));

    // Do NOT hardcode --port/--bitrate/--fps/--bind in binPath so C:\ProgramData\TurboStream\host.toml
    // remains the single source of truth across restarts and reboots.
    let bin_path = format!("\"{}\" --service", target_exe.display());

    let mut create_ok = false;
    let mut last_create_err = String::new();
    for _ in 0..5 {
        let create_out = Command::new("sc")
            .args([
                "create",
                SERVICE_NAME,
                "binPath=",
                &bin_path,
                "start=",
                "auto",
                "obj=",
                "LocalSystem",
                "DisplayName=",
                "TurboStream Host Service",
            ])
            .output()?;
        if create_out.status.success() {
            create_ok = true;
            break;
        }
        last_create_err = format!(
            "{} {}",
            String::from_utf8_lossy(&create_out.stdout),
            String::from_utf8_lossy(&create_out.stderr)
        );
        std::thread::sleep(std::time::Duration::from_millis(600));
    }

    if !create_ok {
        return Err(anyhow!("Failed to create service: {}", last_create_err));
    }

    let _ = Command::new("sc")
        .args([
            "description",
            SERVICE_NAME,
            "TurboStream low-latency remote desktop host running with SYSTEM privileges for UAC and Secure Desktop interaction.",
        ])
        .output();

    let _ = Command::new("sc")
        .args([
            "failure",
            SERVICE_NAME,
            "reset=",
            "86400",
            "actions=",
            "restart/2000/restart/2000/restart/5000",
        ])
        .output();

    let mut started = false;
    let mut last_start_err = String::new();
    for _ in 0..5 {
        let start_out = Command::new("sc").args(["start", SERVICE_NAME]).output()?;
        if start_out.status.success() {
            started = true;
            break;
        }
        last_start_err = format!(
            "{} {}",
            String::from_utf8_lossy(&start_out.stdout),
            String::from_utf8_lossy(&start_out.stderr)
        );
        if last_start_err.contains("already been started") {
            started = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(600));
    }
    if !started {
        return Err(anyhow!(
            "Service '{}' was created, but failed to start: {}",
            SERVICE_NAME,
            last_start_err.trim()
        ));
    }

    Ok(target_exe)
}

pub fn uninstall_system_service() -> Result<()> {
    use std::process::Command;
    let _ = Command::new("sc").args(["stop", SERVICE_NAME]).output();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let _ = Command::new("sc").args(["delete", SERVICE_NAME]).output();
    let _ = Command::new("schtasks")
        .args(["/Delete", "/TN", SERVICE_NAME, "/F"])
        .output();
    Ok(())
}

/// Ensures Windows keeps `HLOCAL` clean if needed; unused placeholder avoided.
#[allow(dead_code)]
fn _unused(_h: HLOCAL) {}
