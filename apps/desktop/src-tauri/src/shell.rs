use std::{
    collections::BTreeMap,
    sync::{LazyLock, Mutex},
};
use tauri::{WebviewWindow, Wry, menu::MenuItem};

/// The tray's open and quit items, and its stop-recording item in a build
/// that records windows.
pub struct TrayText(
    pub MenuItem<Wry>,
    pub MenuItem<Wry>,
    pub Option<MenuItem<Wry>>,
);
type Labels = BTreeMap<String, String>;
static MENUS: LazyLock<BTreeMap<String, Labels>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/menus.json")))
        .expect("validated menus")
});
static LANGUAGE: Mutex<&'static str> = Mutex::new("ko");

pub fn language() -> &'static str {
    *LANGUAGE.lock().unwrap_or_else(|err| err.into_inner())
}

pub fn native_text(language: &str, key: &str) -> Option<&'static str> {
    MENUS.get(language)?.get(key).map(String::as_str)
}

pub fn file_label() -> &'static str {
    native_text(language(), "native.files").expect("validated file menu label")
}

pub fn tray_text(language: &str) -> Option<(String, &'static str, &'static str)> {
    let menu = MENUS.get(language)?;
    Some((
        menu["native.open"].replace("{app}", hhh_edition::APP_NAME),
        &menu["native.quit"],
        &menu["native.stop"],
    ))
}

fn switch_menu(
    current: &mut &'static str,
    requested: &str,
    mut apply: impl FnMut(&str) -> Result<(), ()>,
) -> Result<(), &'static str> {
    let tag = MENUS.get_key_value(requested).ok_or("language")?.0.as_str();
    if apply(tag).is_err() {
        let _ = apply(current);
        return Err("menu");
    }
    *current = tag;
    Ok(())
}

#[tauri::command]
pub fn set_language(state: tauri::State<'_, TrayText>, language: &str) -> Result<(), &'static str> {
    let mut current = LANGUAGE.lock().map_err(|_| "language")?;
    switch_menu(&mut current, language, |lang| {
        let (open, quit, stop) = tray_text(lang).ok_or(())?;
        // Attempt every item on rollback even if one of the OS handles has failed.
        let a = state.0.set_text(open);
        let b = state.1.set_text(quit);
        let c = state.2.as_ref().map_or(Ok(()), |item| item.set_text(stop));
        a.and(b).and(c).map_err(|_| ())
    })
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
            Some((APP_NAME.to_owned() + " 열기", "종료", "창 기록 모두 중지"))
        );
        assert_eq!(
            tray_text("en"),
            Some((
                "Open ".to_owned() + APP_NAME,
                "Quit",
                "Stop all window capture"
            ))
        );
        for (tag, messages) in super::MENUS.iter() {
            let (open, quit, stop) = tray_text(tag).unwrap();
            assert!(open.contains(APP_NAME) && !quit.is_empty() && !stop.is_empty());
            assert!(!messages["native.files"].is_empty());
        }
        assert_eq!(tray_text("../ja"), None);
        assert_eq!(tray_text(""), None);
    }

    #[test]
    fn tray_text_restores_the_last_complete_menu_on_failure() {
        let mut selected = "ko";
        let mut seen = Vec::new();
        assert_eq!(
            super::switch_menu(&mut selected, "en", |tag| {
                seen.push(tag.to_owned());
                if tag == "en" { Err(()) } else { Ok(()) }
            }),
            Err("menu")
        );
        assert_eq!(seen, ["en", "ko"]);
        assert_eq!(selected, "ko");
        assert_eq!(
            super::switch_menu(&mut selected, "../en", |_| panic!()),
            Err("language")
        );
    }
}
