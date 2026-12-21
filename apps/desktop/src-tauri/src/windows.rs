//! One-shot capability check only. No names, paths, window text, input events
//! or per-sample clock values leave this module. Do not use a WTSActive
//! snapshot as proof that the user is unlocked or has not switched sessions.
pub(crate) mod app_observer;
#[cfg(not(hhh_online))]
pub(crate) mod webview_policy;
use std::{ptr, sync::OnceLock};
use windows_sys::Win32::{
    System::{
        RemoteDesktop::{
            ProcessIdToSessionId, WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SERVER_HANDLE, WTSActive,
            WTSConnectState, WTSFreeMemory, WTSGetActiveConsoleSessionId,
            WTSQuerySessionInformationW,
        },
        SystemInformation::GetTickCount64,
    },
    UI::{
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
};

pub fn recording_available() -> bool {
    cfg!(feature = "windows-session-recording")
        && snapshot().is_some_and(|(session, console, front, _, tick)| {
            session == console && console == front && tick != 0 && app_observer::unlocked(session)
        })
}
pub fn unavailable_reason() -> Option<&'static str> {
    // Cache only the coarse result. Re-rendering the list never polls the OS.
    static REASON: OnceLock<&str> = OnceLock::new();
    Some(*REASON.get_or_init(|| reason(snapshot())))
}

// Current session, console session, foreground session, uptime, last input tick.
type Signals = (u32, u32, u32, u64, u32);

fn reason(signals: Option<Signals>) -> &'static str {
    if let Some((session, console, foreground, uptime, last)) = signals
        && session != u32::MAX && session == console && session == foreground
        // LASTINPUTINFO is only 32 bits. A single sample cannot resolve wrap.
        && last != 0 && u32::try_from(uptime).is_ok_and(|tick| last <= tick)
    {
        // Lock, suspend, foreground and permission transitions between samples
        // still need notifications and device validation before enabling time.
        "session_unverified"
    } else {
        "session_unavailable"
    }
}

pub(super) fn session(pid: u32) -> Option<u32> {
    let mut id = 0;
    // SAFETY: writable scalar for the duration of this synchronous query.
    (unsafe { ProcessIdToSessionId(pid, &mut id) } != 0).then_some(id)
}

fn connected(id: u32) -> bool {
    let mut raw = ptr::null_mut();
    let mut size = 0;
    // SAFETY: WTSConnectState requests only the connection-state scalar.
    // Validate the OS buffer length and free every successful allocation.
    unsafe {
        if WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            id,
            WTSConnectState,
            &mut raw,
            &mut size,
        ) == 0
            || raw.is_null()
        {
            return false;
        }
        let active = size as usize == size_of::<WTS_CONNECTSTATE_CLASS>()
            && raw.cast::<WTS_CONNECTSTATE_CLASS>().read_unaligned() == WTSActive;
        WTSFreeMemory(raw.cast());
        active
    }
}

pub(super) fn snapshot() -> Option<Signals> {
    let current = session(std::process::id())?;
    if !connected(current) {
        return None;
    }
    let mut pid = 0;
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: only pass a non-null foreground handle back to User32. Output
    // pointers remain valid for the synchronous calls. A disappearing window,
    // failed PID lookup or changed foreground invalidates this snapshot.
    unsafe {
        let console = WTSGetActiveConsoleSessionId();
        if current != console || console == u32::MAX {
            return None;
        }
        let window = GetForegroundWindow();
        if window.is_null()
            || GetWindowThreadProcessId(window, &mut pid) == 0
            || pid == 0
            || GetLastInputInfo(&mut info) == 0
            || window != GetForegroundWindow()
        {
            return None;
        }
        Some((
            current,
            console,
            session(pid)?,
            GetTickCount64(),
            info.dwTime,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_console_does_not_prove_an_uninterrupted_unlocked_session() {
        assert_eq!(
            reason(Some((7, 7, 7, 50_000, 49_000))),
            "session_unverified"
        );
        assert_eq!(reason(None), "session_unavailable");
    }

    #[test]
    fn reject_ambiguous_ticks_or_foreground_sessions() {
        for invalid in [
            (7, 8, 7, 50, 40),
            (7, 7, 8, 50, 40),
            (u32::MAX, u32::MAX, u32::MAX, 50, 40),
            (7, 7, 7, 50, 51),
            (7, 7, 7, 50, 0),
            (7, 7, 7, (1u64 << 32) + 50, 40),
        ] {
            assert_eq!(reason(Some(invalid)), "session_unavailable");
        }
    }
}
