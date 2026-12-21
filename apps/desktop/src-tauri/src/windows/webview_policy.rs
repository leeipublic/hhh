//! Do not edit machine/user policy or depend on diagnostic browser flags.
//! ECS is runtime traffic, outside the renderer's CSP and navigation hook.
use std::{ffi::OsString, process::ExitCode};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW,
    },
};

pub(crate) fn local_page(url: &tauri::Url) -> bool {
    url.scheme() == "http"
        && url.host_str() == Some("tauri.localhost")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

fn policy(root: HKEY) -> Result<Option<u32>, ()> {
    let key: Vec<_> = "SOFTWARE\\Policies\\Microsoft\\Edge\\WebView2\0"
        .encode_utf16()
        .collect();
    let name: Vec<_> = "ExperimentationAndConfigurationServiceControl\0"
        .encode_utf16()
        .collect();
    let mut value = 0u32;
    let mut size = 4u32;
    // SAFETY: NUL terminated UTF-16 input and a writable DWORD-sized buffer.
    let status = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    match status {
        ERROR_SUCCESS if size == 4 => Ok(Some(value)),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        _ => Err(()),
    }
}

// Decline ambiguous scopes rather than guessing which policy will win.
// This checks one policy only. It does not certify network isolation.
fn restricted(machine: Result<Option<u32>, ()>, user: Result<Option<u32>, ()>) -> bool {
    matches!(
        (machine, user),
        (Ok(Some(0)), Ok(None | Some(0))) | (Ok(None), Ok(Some(0)))
    )
}

pub(crate) fn preflight(args: impl Iterator<Item = OsString>) -> Option<ExitCode> {
    let mut check = false;
    let mut require = false;
    for arg in args {
        check |= arg == "--check-webview2-ecs";
        require |= arg == "--require-webview2-ecs-off";
    }
    if !check && !require {
        return None;
    }
    if !restricted(policy(HKEY_LOCAL_MACHINE), policy(HKEY_CURRENT_USER)) {
        eprintln!("WebView2 ECS RestrictedMode is missing, conflicting or unreadable.");
        return Some(ExitCode::from(78));
    }
    check.then_some(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bundled_windows_pages_can_navigate() {
        for (page, expected) in [
            ("http://tauri.localhost/index.html#timeline", true),
            ("https://tauri.localhost/", false),
            ("http://tauri.localhost:8888/", false),
            ("http://tauri.localhost.example.org/", false),
            ("http://tauri.localhost@example.org/", false),
            ("http://user@tauri.localhost/", false),
            ("file:///C:/", false),
            ("data:text/plain,a", false),
            ("http://127.0.0.1/", false),
        ] {
            assert_eq!(local_page(&page.parse().unwrap()), expected);
        }
    }

    #[test]
    fn ecs_must_be_explicit_and_unambiguous() {
        let off = Ok(Some(0));
        let missing = Ok(None);
        assert!(!restricted(missing, missing));
        assert!(restricted(off, missing));
        assert!(restricted(missing, off));
        assert!(restricted(off, off));
        for bad in [Ok(Some(1)), Ok(Some(2)), Ok(Some(3)), Err(())] {
            assert!(!restricted(bad, off));
            assert!(!restricted(off, bad));
        }
        assert!(preflight(std::iter::empty()).is_none());
    }
}
