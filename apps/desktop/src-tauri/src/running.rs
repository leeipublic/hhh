// Short-lived display names only. They must never identify a time-recording grant.
#[cfg(test)]
fn display_names(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut unique = std::collections::BTreeMap::new();
    for name in names {
        if !name.trim().is_empty() {
            unique.entry(name.to_lowercase()).or_insert(name);
        }
    }
    unique.into_values().collect()
}

#[cfg(any(windows, test))]
fn windows_name(path: &str) -> Option<String> {
    let file = path.rsplit(['\\', '/']).next()?;
    let (stem, extension) = file.rsplit_once('.')?;
    if !extension.eq_ignore_ascii_case("exe") || stem.trim().is_empty() {
        return None;
    }
    match stem.to_ascii_lowercase().as_str() {
        "applicationframehost"
        | "searchhost"
        | "startmenuexperiencehost"
        | "shellexperiencehost"
        | "textinputhost"
        | "msedgewebview2" => None,
        "winword" => Some("Word".into()),
        "powerpnt" => Some("PowerPoint".into()),
        "excel" => Some("Excel".into()),
        _ => Some(stem.to_owned()),
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn entries(
    iter: impl Iterator<Item = (String, Option<String>)>,
) -> Vec<crate::native_icons::Entry> {
    let mut apps = std::collections::BTreeMap::new();
    for (name, icon_key) in iter {
        if !name.trim().is_empty() {
            apps.entry((name.to_lowercase(), icon_key.clone()))
                .or_insert(crate::native_icons::Entry { name, icon_key });
        }
    }
    apps.into_values().collect()
}

#[cfg(windows)]
pub use windows::apps;

#[cfg(windows)]
pub(crate) mod windows {
    use std::collections::BTreeSet;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HWND, LPARAM},
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        System::{
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GW_OWNER, GWL_EXSTYLE, GetShellWindow, GetWindow, GetWindowLongW,
            GetWindowThreadProcessId, IsWindowVisible, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW,
        },
    };

    fn session(pid: u32) -> Option<u32> {
        let mut id = 0;
        // SAFETY: id is valid writable storage for the duration of the call.
        (unsafe { ProcessIdToSessionId(pid, &mut id) } != 0).then_some(id)
    }

    unsafe extern "system" fn collect(window: HWND, data: LPARAM) -> i32 {
        // SAFETY: EnumWindows supplies each handle and calls synchronously with
        // exclusive access to the set borrowed in apps().
        unsafe {
            if IsWindowVisible(window) == 0 || window == GetShellWindow() {
                return 1;
            }
            let style = GetWindowLongW(window, GWL_EXSTYLE) as u32;
            if style & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0
                || (style & WS_EX_APPWINDOW == 0 && !GetWindow(window, GW_OWNER).is_null())
            {
                return 1;
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(
                window,
                DWMWA_CLOAKED as u32,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            ) < 0
                || cloaked != 0
            {
                return 1;
            }
            let mut pid = 0;
            if GetWindowThreadProcessId(window, &mut pid) != 0 {
                (*(data as *mut BTreeSet<u32>)).insert(pid);
            }
        }
        1
    }

    pub(crate) fn name(pid: u32, buffer: &mut [u16]) -> Option<String> {
        super::windows_name(&path(pid, buffer, None)?)
    }
    pub(crate) fn path(pid: u32, buffer: &mut [u16], start: Option<u128>) -> Option<String> {
        use windows_sys::Win32::{Foundation::FILETIME, System::Threading::GetProcessTimes};
        let mut length = buffer.len() as u32;
        // SAFETY: the handle is used only on success, closed exactly once, and
        // the buffer capacity is passed in UTF-16 code units.
        let ok = unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            if let Some(expected) = start {
                let [mut a, mut b, mut c, mut d] = [FILETIME::default(); 4];
                if GetProcessTimes(handle, &mut a, &mut b, &mut c, &mut d) == 0
                    || ((a.dwHighDateTime as u128) << 32 | a.dwLowDateTime as u128) != expected
                {
                    CloseHandle(handle);
                    return None;
                }
            }
            let result = QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                buffer.as_mut_ptr(),
                &mut length,
            );
            CloseHandle(handle);
            result
        };
        if ok == 0 {
            return None;
        }
        String::from_utf16(&buffer[..length as usize]).ok()
    }

    pub(crate) fn pids() -> Option<BTreeSet<u32>> {
        let mut pids = BTreeSet::<u32>::new();
        // SAFETY: collect borrows the set for the synchronous callback only.
        (unsafe { EnumWindows(Some(collect), (&raw mut pids) as LPARAM) } != 0).then_some(pids)
    }
    pub fn apps() -> Vec<crate::native_icons::Entry> {
        let Some(current) = session(std::process::id()) else {
            return Vec::new();
        };
        let mut pids = BTreeSet::<u32>::new();
        // SAFETY: the set stays live and is only accessed by collect until return.
        if unsafe { EnumWindows(Some(collect), (&raw mut pids) as LPARAM) } == 0 {
            return Vec::new();
        }
        let mut buffer = vec![0; 32768];
        super::entries(
            pids.into_iter()
                .filter(|&pid| pid != std::process::id() && session(pid) == Some(current))
                .filter_map(|pid| {
                    let path = path(pid, &mut buffer, None)?;
                    Some((
                        super::windows_name(&path)?,
                        crate::native_icons::register(&path),
                    ))
                }),
        )
    }
}

#[cfg(target_os = "macos")]
pub fn apps() -> Vec<crate::native_icons::Entry> {
    use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};

    objc2::rc::autoreleasepool(|_| {
        let current = NSRunningApplication::currentApplication();
        let running = NSWorkspace::sharedWorkspace().runningApplications();
        entries((0..running.count()).filter_map(|index| {
            let app = running.objectAtIndex(index);
            if app == current
                || app.isTerminated()
                || app.activationPolicy() != NSApplicationActivationPolicy::Regular
            {
                return None;
            }
            let name = app.localizedName()?.to_string();
            Some((
                name,
                app.bundleIdentifier()
                    .and_then(|id| crate::native_icons::register(&id.to_string())),
            ))
        }))
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn apps() -> Vec<crate::native_icons::Entry> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_shows_names_without_paths_and_groups_multiple_instances() {
        let paths = [
            r"C:\Office\WINWORD.EXE",
            r"D:\Office\winword.exe",
            r"C:\Tools\그림 편집기.exe",
            r"C:\Tools\krita.exe",
            r"C:\Tools\Krita.exe",
        ];
        assert_eq!(
            display_names(paths.into_iter().filter_map(windows_name)),
            ["krita", "Word", "그림 편집기"]
        );
    }

    #[test]
    fn skips_shell_helpers_and_empty_names() {
        for path in [
            r"C:\Windows\System32\ApplicationFrameHost.exe",
            r"C:\Windows\SystemApps\SearchHost.exe",
            r"C:\Windows\SystemApps\StartMenuExperienceHost.exe",
            r"C:\Windows\System32\TextInputHost.exe",
            r"C:\.exe",
            "",
        ] {
            assert_eq!(windows_name(path), None);
        }
    }
}
