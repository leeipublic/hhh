use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{WebviewWindow, Wry, menu::MenuItem};

/// The tray's open and quit items, and its stop-recording item in a build
/// that records windows.
pub struct TrayText(
    pub MenuItem<Wry>,
    pub MenuItem<Wry>,
    pub Option<MenuItem<Wry>>,
);
static ENGLISH: AtomicBool = AtomicBool::new(false);

/// Whether the app last switched its display language to English.
pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

pub fn file_label() -> &'static str {
    if english() {
        "Work files"
    } else {
        "작업 파일"
    }
}

/// Tray menu text in a display language: the open item, the quit item and
/// the item that stops every window recording.
pub fn tray_text(language: &str) -> Option<(String, &'static str, &'static str)> {
    use hhh_edition::APP_NAME;
    match language {
        "ko" => Some((format!("{APP_NAME} 열기"), "종료", "화면 녹화 중지")),
        "en" => Some((format!("Open {APP_NAME}"), "Quit", "Stop window recording")),
        _ => None,
    }
}

#[tauri::command]
pub fn set_language(state: tauri::State<'_, TrayText>, language: &str) -> Result<(), &'static str> {
    let (open, quit, stop) = tray_text(language).ok_or("language")?;
    ENGLISH.store(language == "en", Ordering::Relaxed);
    state
        .0
        .set_text(open)
        .and_then(|()| state.1.set_text(quit))
        .and_then(|()| state.2.as_ref().map_or(Ok(()), |item| item.set_text(stop)))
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

#[cfg(test)]
mod tests {
    use super::tray_text;
    use hhh_edition::APP_NAME;

    // The boundary test of each edition pins `APP_NAME`; this pins the text
    // around it, as the tray showed it before the name moved.
    #[test]
    fn tray_text_names_the_app_in_each_language() {
        assert_eq!(
            tray_text("ko"),
            Some((APP_NAME.to_owned() + " 열기", "종료", "화면 녹화 중지"))
        );
        assert_eq!(
            tray_text("en"),
            Some((
                "Open ".to_owned() + APP_NAME,
                "Quit",
                "Stop window recording"
            ))
        );
        assert_eq!(tray_text("ja"), None);
        assert_eq!(tray_text(""), None);
    }
}
