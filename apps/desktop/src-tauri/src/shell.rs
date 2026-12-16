use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{WebviewWindow, Wry, menu::MenuItem};

pub struct TrayText(pub MenuItem<Wry>, pub MenuItem<Wry>);
static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn file_label() -> &'static str {
    if ENGLISH.load(Ordering::Relaxed) {
        "Work files"
    } else {
        "작업 파일"
    }
}

#[tauri::command]
pub fn set_language(state: tauri::State<'_, TrayText>, language: &str) -> Result<(), &'static str> {
    let (open, quit) = match language {
        "ko" => ("hhh Offline 열기", "종료"),
        "en" => ("Open hhh Offline", "Quit"),
        _ => return Err("language"),
    };
    ENGLISH.store(language == "en", Ordering::Relaxed);
    state
        .0
        .set_text(open)
        .and_then(|()| state.1.set_text(quit))
        .map_err(|_| "menu")
}

#[tauri::command]
pub fn window_control(window: WebviewWindow, action: &str) -> Result<bool, &'static str> {
    if !cfg!(windows) || window.label() != "main" {
        return Err("window");
    }
    let result = match action {
        "mount" => {
            window.set_decorations(false).map_err(|_| "frame")?;
            return Ok(always_visible());
        }
        "drag" => window.start_dragging(),
        "minimize" => window.minimize(),
        "toggle" => {
            if window.is_maximized().map_err(|_| "state")? {
                window.unmaximize()
            } else {
                window.maximize()
            }
        }
        "close" => window.close(),
        "state" => return window.is_maximized().map_err(|_| "state"),
        #[cfg(windows)]
        "menu" => {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                PostMessageW, SC_KEYMENU, WM_SYSCOMMAND,
            };
            let hwnd = window.hwnd().map_err(|_| "window")?;
            // SAFETY: post the standard Alt+Space system command to our own live window.
            unsafe {
                PostMessageW(hwnd.0, WM_SYSCOMMAND, SC_KEYMENU as usize, 32);
            }
            return Ok(false);
        }
        _ => return Err("action"),
    };
    result.map(|()| false).map_err(|_| "window")
}

#[cfg(windows)]
fn always_visible() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let key: Vec<u16> = "Control Panel\\Accessibility\0".encode_utf16().collect();
    let value: Vec<u16> = "DynamicScrollbars\0".encode_utf16().collect();
    let mut dynamic = 1u32;
    let mut size = 4u32;
    // SAFETY: both names terminate in NUL, the output is a single DWORD.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut dynamic).cast(),
            &mut size,
        )
    };
    result == 0 && dynamic == 0
}
#[cfg(not(windows))]
fn always_visible() -> bool {
    false
}
