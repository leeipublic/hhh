use crate::app_sessions::observer::{Frame, Sample};
use hhh_core::app_session::{Execution, Reason};
use std::{
    ptr::{null, null_mut},
    sync::atomic::{AtomicU32, Ordering},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HWND, LPARAM, LRESULT, WPARAM},
    System::{
        LibraryLoader::GetModuleHandleW,
        RemoteDesktop::*,
        Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::*,
    },
};
pub const SCOPE: &str = "windows-desktop-v1";
static EVENTS: AtomicU32 = AtomicU32::new(0);
#[derive(Default)]
struct Releases(Vec<Box<dyn FnOnce() -> bool>>);
impl Drop for Releases {
    fn drop(&mut self) {
        while let Some(f) = self.0.pop() {
            f();
        }
    }
}
unsafe extern "system" fn foreground(
    _: HWINEVENTHOOK,
    event: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if matches!(
        event,
        EVENT_SYSTEM_FOREGROUND | EVENT_OBJECT_CREATE | EVENT_OBJECT_DESTROY | EVENT_OBJECT_SHOW
    ) {
        EVENTS.fetch_add(1, Ordering::SeqCst);
    }
}
unsafe extern "system" fn boundary(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if matches!(
        msg,
        WM_WTSSESSION_CHANGE | WM_POWERBROADCAST | WM_TIMECHANGE | WM_ENDSESSION | WM_DESTROY
    ) {
        EVENTS.fetch_add(2, Ordering::SeqCst);
    }
    // SAFETY: pass the original window procedure arguments through.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

pub(crate) fn unlocked(id: u32) -> bool {
    let mut data = null_mut();
    let mut bytes = 0;
    // SAFETY: The returned allocation belongs to WTS. Check the level
    // and length before reading and retain no strings from the record.
    unsafe {
        if WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            id,
            WTSSessionInfoEx,
            &mut data,
            &mut bytes,
        ) == 0
            || data.is_null()
        {
            return false;
        }
        let ok = if bytes as usize >= size_of::<WTSINFOEXW>() {
            let info = data.cast::<WTSINFOEXW>().read_unaligned();
            info.Level == 1
                && info.Data.WTSInfoExLevel1.SessionId == id
                && info.Data.WTSInfoExLevel1.SessionState == WTSActive
                && info.Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_UNLOCK as i32
        } else {
            false
        };
        WTSFreeMemory(data.cast());
        ok
    }
}

fn pump() -> Option<()> {
    // SAFETY: this lab thread owns only this subscription. Dispatch
    // sent messages too; filtering for posted WTS messages loses them.
    unsafe {
        let mut msg = MSG::default();
        for _ in 0..256 {
            if PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) == 0 {
                return Some(());
            }
            if msg.message == WM_QUIT {
                return None;
            }
            DispatchMessageW(&msg);
        }
    }
    None
}

pub struct Observer {
    _guards: Releases,
    known: std::collections::BTreeMap<Execution, String>,
}
impl Observer {
    pub fn start() -> Option<Self> {
        let mut releases = Releases::default();
        // SAFETY: static callbacks retain no borrowed pointers. The
        // non-Send release stack outlives the window and registrations.
        unsafe {
            let class = windows_sys::w!("HHH.AppObserver");
            let instance = GetModuleHandleW(null());
            if instance.is_null()
                || RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(boundary),
                    hInstance: instance,
                    lpszClassName: class,
                    ..Default::default()
                }) == 0
            {
                return None;
            }
            releases
                .0
                .push(Box::new(move || UnregisterClassW(class, instance) != 0));
            let hwnd = CreateWindowExW(
                0,
                class,
                null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                return None;
            }
            releases.0.push(Box::new(move || DestroyWindow(hwnd) != 0));
            if WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) == 0 {
                return None;
            }
            releases.0.push(Box::new(move || {
                WTSUnRegisterSessionNotification(hwnd) != 0
            }));

            for event in [
                EVENT_SYSTEM_FOREGROUND,
                EVENT_OBJECT_CREATE,
                EVENT_OBJECT_DESTROY,
                EVENT_OBJECT_SHOW,
            ] {
                let hook = SetWinEventHook(
                    event,
                    event,
                    null_mut(),
                    Some(foreground),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                );
                if hook.is_null() {
                    return None;
                }
                releases.0.push(Box::new(move || UnhookWinEvent(hook) != 0));
            }
        }
        Some(Self {
            _guards: releases,
            known: Default::default(),
        })
    }
    pub fn changed(&mut self) -> u32 {
        if pump().is_none() {
            return 2;
        }
        EVENTS.swap(0, Ordering::SeqCst)
    }
    // No window enumeration or app name lookup between inventory checks.
    pub fn foreground_frame(&self) -> Sample {
        let session = super::session(std::process::id()).ok_or(Reason::Session)?;
        if !unlocked(session) || unsafe { WTSGetActiveConsoleSessionId() } != session {
            return Err(Reason::Session);
        }
        // SAFETY: the HWND is used for comparison/PID lookup only. Querying
        // creation time distinguishes a recycled PID. Always close the handle.
        unsafe {
            let win = GetForegroundWindow();
            let mut pid = 0;
            if win.is_null()
                || GetWindowThreadProcessId(win, &mut pid) == 0
                || super::session(pid) != Some(session)
            {
                return Err(Reason::Lost);
            }
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return Err(Reason::Permission);
            }
            let [mut a, mut b, mut c, mut d] = [FILETIME::default(); 4];
            let ok = GetProcessTimes(h, &mut a, &mut b, &mut c, &mut d);
            CloseHandle(h);
            let key = Execution {
                session,
                pid,
                start: ((a.dwHighDateTime as u128) << 32) | a.dwLowDateTime as u128,
            };
            if ok == 0 || win != GetForegroundWindow() || !self.known.contains_key(&key) {
                return Err(Reason::Lost);
            }
            Ok(Frame {
                front: Some(key),
                apps: self.known.clone(),
            })
        }
    }
    pub fn snapshot(&mut self) -> Sample {
        use crate::running::windows::{name, pids};
        let session = super::session(std::process::id()).ok_or(Reason::Session)?;
        if !unlocked(session) || unsafe { WTSGetActiveConsoleSessionId() } != session {
            return Err(Reason::Session);
        }
        let visible = pids().ok_or(Reason::Lost)?;
        let mut ids = visible.clone();
        ids.extend(self.known.keys().map(|k| k.pid));
        let mut f = Frame {
            front: None,
            apps: Default::default(),
        };
        let mut buf = vec![0; 32768];
        // SAFETY: handles are closed after query. No window text is read.
        unsafe {
            let win = GetForegroundWindow();
            let mut front = 0;
            if !win.is_null() {
                GetWindowThreadProcessId(win, &mut front);
            }
            for pid in ids {
                if super::session(pid) != Some(session) {
                    continue;
                }
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if h.is_null() {
                    if visible.contains(&pid) {
                        return Err(Reason::Permission);
                    }
                    continue;
                }
                let [mut a, mut b, mut c, mut d] = [FILETIME::default(); 4];
                let ok = GetProcessTimes(h, &mut a, &mut b, &mut c, &mut d);
                CloseHandle(h);
                if ok == 0 {
                    return Err(Reason::Lost);
                }
                let key = Execution {
                    session,
                    pid,
                    start: ((a.dwHighDateTime as u128) << 32) | a.dwLowDateTime as u128,
                };
                if !visible.contains(&pid) && !self.known.contains_key(&key) {
                    continue;
                }
                if pid == front {
                    f.front = Some(key)
                }
                f.apps.insert(key, name(pid, &mut buf).unwrap_or_default());
            }
            if win != GetForegroundWindow() {
                return Err(Reason::Lost);
            }
        }
        self.known = f.apps.clone();
        Ok(f)
    }
}
