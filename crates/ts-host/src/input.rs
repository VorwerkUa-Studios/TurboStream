use anyhow::Result;
use ts_protocol::InputEvent;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_SCANCODE, KEYEVENTF_EXTENDEDKEY,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_HWHEEL, MOUSEINPUT,
};

pub fn release_all_modifiers() {
    crate::video::capture::attach_to_input_desktop();
    unsafe {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            VK_CONTROL, VK_LCONTROL, VK_RCONTROL,
            VK_MENU, VK_LMENU, VK_RMENU,
            VK_SHIFT, VK_LSHIFT, VK_RSHIFT,
            VK_LWIN, VK_RWIN,
        };

        let vks = [
            VK_CONTROL, VK_LCONTROL, VK_RCONTROL,
            VK_MENU, VK_LMENU, VK_RMENU,
            VK_SHIFT, VK_LSHIFT, VK_RSHIFT,
            VK_LWIN, VK_RWIN,
        ];

        let mut inputs = Vec::with_capacity(vks.len());
        for vk in vks {
            let mut inp = INPUT::default();
            inp.r#type = INPUT_KEYBOARD;
            inp.Anonymous = INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            };
            inputs.push(inp);
        }

        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Spawns a dedicated OS thread for input injection so SetThreadDesktop() stays
/// pinned and tracks Secure Desktop / UAC / Lock Screen transitions cleanly.
pub fn spawn_input_worker() -> std::sync::mpsc::SyncSender<InputEvent> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<InputEvent>(512);
    std::thread::Builder::new()
        .name("ts-input-injector".into())
        .spawn(move || {
            let mut last_desktop_check = std::time::Instant::now() - std::time::Duration::from_secs(1);
            while let Ok(event) = rx.recv() {
                if last_desktop_check.elapsed() >= std::time::Duration::from_millis(50) {
                    crate::video::capture::attach_to_input_desktop();
                    last_desktop_check = std::time::Instant::now();
                }
                if let Err(e) = inject_input(event) {
                    tracing::warn!("Input injection error: {}", e);
                }
            }
        })
        .expect("Failed to spawn input injector thread");
    tx
}

pub fn inject_input(event: InputEvent) -> Result<()> {
    unsafe {
        let mut input = INPUT::default();

        match event {
            InputEvent::MouseMove { dx, dy } => {
                input.r#type = INPUT_MOUSE;
                input.Anonymous = INPUT_0 {
                    mi: MOUSEINPUT {
                        dx,
                        dy,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                };
            }
            InputEvent::MouseAbsolute { x, y } => {
                input.r#type = INPUT_MOUSE;
                input.Anonymous = INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: (x * 65535.0) as i32,
                        dy: (y * 65535.0) as i32,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                };
            }
            InputEvent::MouseButton { button, pressed } => {
                let flags = match (button, pressed) {
                    (1, true) => MOUSEEVENTF_LEFTDOWN,
                    (1, false) => MOUSEEVENTF_LEFTUP,
                    (2, true) => MOUSEEVENTF_MIDDLEDOWN,
                    (2, false) => MOUSEEVENTF_MIDDLEUP,
                    (3, true) => MOUSEEVENTF_RIGHTDOWN,
                    (3, false) => MOUSEEVENTF_RIGHTUP,
                    _ => return Ok(()),
                };
                
                input.r#type = INPUT_MOUSE;
                input.Anonymous = INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                };
            }
            InputEvent::MouseWheel { dx, dy } => {
                // Vertical wheel
                if dy != 0 {
                    let mut inp = INPUT::default();
                    inp.r#type = INPUT_MOUSE;
                    inp.Anonymous = INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouseData: dy as u32,
                            dwFlags: MOUSEEVENTF_WHEEL,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    };
                    SendInput(&[inp], std::mem::size_of::<INPUT>() as i32);
                }
                // Horizontal wheel
                if dx != 0 {
                    let mut inp = INPUT::default();
                    inp.r#type = INPUT_MOUSE;
                    inp.Anonymous = INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouseData: dx as u32,
                            dwFlags: MOUSEEVENTF_HWHEEL,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    };
                    SendInput(&[inp], std::mem::size_of::<INPUT>() as i32);
                }
                return Ok(());
            }
            InputEvent::Key { vk, scancode, pressed, extended } => {
                let actual_scan = if scancode != 0 {
                    scancode
                } else {
                    windows::Win32::UI::Input::KeyboardAndMouse::MapVirtualKeyW(
                        vk as u32,
                        windows::Win32::UI::Input::KeyboardAndMouse::MAPVK_VK_TO_VSC,
                    ) as u16
                };

                let mut flags = windows::Win32::UI::Input::KeyboardAndMouse::KEYBD_EVENT_FLAGS(0);
                if !pressed {
                    flags |= KEYEVENTF_KEYUP;
                }
                if extended {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }

                // For PrintScreen (VK_SNAPSHOT = 0x2C) and modifier keys (Shift, Ctrl, Alt, Win),
                // do NOT set KEYEVENTF_SCANCODE because Windows ignores wVk and
                // fails to trigger screenshot tools or system shortcuts (Win+Shift+S, PrtScn, Alt+Tab, etc.)
                let is_special_or_modifier = matches!(
                    vk,
                    0x2C | // VK_SNAPSHOT (PrintScreen)
                    0x10 | 0xA0 | 0xA1 | // Shift
                    0x11 | 0xA2 | 0xA3 | // Ctrl
                    0x12 | 0xA4 | 0xA5 | // Alt
                    0x5B | 0x5C          // Win (LWin, RWin)
                );

                let (target_vk, target_scan) = if actual_scan != 0 && !is_special_or_modifier {
                    flags |= KEYEVENTF_SCANCODE;
                    (vk, actual_scan)
                } else {
                    (vk, actual_scan)
                };

                input.r#type = INPUT_KEYBOARD;
                input.Anonymous = INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(target_vk),
                        wScan: target_scan,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                };
            }
            InputEvent::ClipboardSync(text) => {
                let _ = set_clipboard_text(&text);
                return Ok(());
            }
            InputEvent::StreamControl(_) => {
                return Ok(());
            }
        }

        let sent = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
        if sent == 0 {
            // Input desktop may have just switched (e.g., UAC or Lock screen) — re-attach and retry once
            crate::video::capture::attach_to_input_desktop();
            let retry_sent = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
            if retry_sent == 0 {
                let err = windows::Win32::Foundation::GetLastError();
                if err.0 != 0 {
                    tracing::warn!("SendInput failed with error code: 0x{:08X}", err.0);
                }
            }
        }
    }
    
    Ok(())
}

use std::sync::Mutex;
static LAST_CLIPBOARD: Mutex<String> = Mutex::new(String::new());

pub fn set_clipboard_text(text: &str) -> Result<()> {
    if text.len() > 65536 {
        return Ok(());
    }
    let normalized = text.replace("\r\n", "\n");
    {
        let mut last = LAST_CLIPBOARD.lock().unwrap();
        *last = normalized;
    }
    unsafe {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn OpenClipboard(hWndNewOwner: *mut std::ffi::c_void) -> i32;
            fn CloseClipboard() -> i32;
            fn EmptyClipboard() -> i32;
            fn SetClipboardData(uFormat: u32, hMem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GlobalAlloc(uFlags: u32, dwBytes: usize) -> *mut std::ffi::c_void;
            fn GlobalLock(hMem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
            fn GlobalUnlock(hMem: *mut std::ffi::c_void) -> i32;
        }

        const CF_UNICODETEXT: u32 = 13;
        const GMEM_MOVEABLE: u32 = 0x0002;

        let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes_len = utf16.len() * std::mem::size_of::<u16>();

        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err(anyhow::anyhow!("Failed to open clipboard"));
        }
        EmptyClipboard();

        let h_mem = GlobalAlloc(GMEM_MOVEABLE, bytes_len);
        if !h_mem.is_null() {
            let ptr = GlobalLock(h_mem) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
                GlobalUnlock(h_mem);
                SetClipboardData(CF_UNICODETEXT, h_mem);
            }
        }
        CloseClipboard();
    }
    Ok(())
}

pub fn get_clipboard_text() -> Result<Option<String>> {
    unsafe {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn OpenClipboard(hWndNewOwner: *mut std::ffi::c_void) -> i32;
            fn CloseClipboard() -> i32;
            fn GetClipboardData(uFormat: u32) -> *mut std::ffi::c_void;
            fn IsClipboardFormatAvailable(format: u32) -> i32;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GlobalLock(hMem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
            fn GlobalUnlock(hMem: *mut std::ffi::c_void) -> i32;
        }

        const CF_UNICODETEXT: u32 = 13;

        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
            return Ok(None);
        }
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Ok(None);
        }

        let h_mem = GetClipboardData(CF_UNICODETEXT);
        let result = if !h_mem.is_null() {
            let ptr = GlobalLock(h_mem) as *const u16;
            if !ptr.is_null() {
                let mut len = 0;
                while *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                let s = String::from_utf16_lossy(slice);
                GlobalUnlock(h_mem);
                Some(s)
            } else {
                None
            }
        } else {
            None
        };

        CloseClipboard();

        if let Some(ref text) = result {
            if text.len() > 65536 {
                return Ok(None);
            }
            let normalized = text.replace("\r\n", "\n");
            let mut last = LAST_CLIPBOARD.lock().unwrap();
            if normalized == *last {
                return Ok(None);
            }
            *last = normalized;
        }

        Ok(result)
    }
}
