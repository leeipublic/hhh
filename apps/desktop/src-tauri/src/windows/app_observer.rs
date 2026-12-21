use crate::app_sessions::observer::{Frame, Sample};
use hhh_core::app_session::{Execution, Reason};
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::atomic::{AtomicU32, Ordering},
};
use windows_sys::Win32::{
    Foundation::{FILETIME, HWND, LPARAM, LRESULT, WAIT_TIMEOUT, WPARAM},
    System::{
        LibraryLoader::GetModuleHandleW,
        RemoteDesktop::*,
        Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            WaitForSingleObject,
        },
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
impl Releases {
    fn close(&mut self) -> bool {
        let mut ok = true;
        while let Some(f) = self.0.pop() {
            ok &= f(); // A failed unsubscribe must not skip the remaining handles.
        }
        ok
    }
}
impl Drop for Releases {
    fn drop(&mut self) {
        self.close();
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

fn console() -> Result<u32, Reason> {
    let id = super::session(std::process::id()).ok_or(Reason::Session)?;
    // SAFETY: no pointers or owned handles are involved.
    if id == u32::MAX || unsafe { WTSGetActiveConsoleSessionId() } != id || !unlocked(id) {
        return Err(Reason::Session);
    }
    Ok(id)
}

#[derive(PartialEq)]
struct Front {
    window: HWND,
    thread: u32,
    pid: u32,
}
impl Front {
    fn read() -> Result<Self, Reason> {
        // SAFETY: use the borrowed HWND for owner lookup and comparison only.
        unsafe {
            let window = GetForegroundWindow();
            if window.is_null() {
                return Err(Reason::Lost);
            }
            let mut pid = 0;
            let thread = GetWindowThreadProcessId(window, &mut pid);
            if thread == 0 || pid == 0 {
                return Err(Reason::Lost);
            }
            Ok(Self {
                window,
                thread,
                pid,
            })
        }
    }
}

struct Process(OwnedHandle);
impl Process {
    fn open(pid: u32) -> Result<Self, Reason> {
        // SAFETY: a successful OpenProcess transfers one closeable handle.
        unsafe {
            let h = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            );
            if h.is_null() {
                return Err(Reason::Permission);
            }
            Ok(Self(OwnedHandle::from_raw_handle(h)))
        }
    }
    fn execution(&self, session: u32, pid: u32) -> Result<Execution, Reason> {
        let [mut a, mut b, mut c, mut d] = [FILETIME::default(); 4];
        // SAFETY: self keeps the process handle alive. All four outputs are writable.
        if unsafe { GetProcessTimes(self.0.as_raw_handle(), &mut a, &mut b, &mut c, &mut d) } == 0 {
            return Err(Reason::Lost);
        }
        let start = (u128::from(a.dwHighDateTime) << 32) | u128::from(a.dwLowDateTime);
        if start == 0 || super::session(pid) != Some(session) {
            return Err(Reason::Lost);
        }
        Ok(Execution {
            session,
            pid,
            start,
        })
    }
    fn check_running(&self) -> Result<(), Reason> {
        // SAFETY: a nonblocking wait on an owned process with SYNCHRONIZE.
        // A signaled object means this execution ended, even if a new process
        // has acquired its PID. A failed wait cannot establish continuity.
        if unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) } != WAIT_TIMEOUT {
            return Err(Reason::Lost);
        }
        Ok(())
    }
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
        let session = console()?;
        let front = Front::read()?;
        let process = Process::open(front.pid)?;
        let key = process.execution(session, front.pid)?;
        if !self.known.contains_key(&key) || front != Front::read()? {
            return Err(Reason::Lost);
        }
        process.check_running()?;
        Ok(Frame {
            front: Some(key),
            apps: self.known.clone(),
        })
    }
    pub fn snapshot(&mut self) -> Sample {
        let result = self.inventory();
        // A quick foreground read must not restore a pre-interruption inventory.
        match &result {
            Ok(frame) => self.known.clone_from(&frame.apps),
            Err(_) => self.known.clear(),
        }
        result
    }
    fn inventory(&self) -> Sample {
        use crate::running::windows::{name, pids};
        let session = console()?;
        let front = Front::read()?;
        let active = Process::open(front.pid)?;
        let expected = active.execution(session, front.pid)?;
        let visible = pids().ok_or(Reason::Lost)?;
        let mut ids = visible.clone();
        ids.extend(self.known.keys().map(|k| k.pid));
        let mut apps = std::collections::BTreeMap::new();
        let mut buf = vec![0; 32768];
        for pid in ids {
            if super::session(pid) != Some(session) {
                continue;
            }
            let process = match Process::open(pid) {
                Ok(p) => p,
                Err(_) if !visible.contains(&pid) => continue,
                Err(reason) => return Err(reason),
            };
            let key = process.execution(session, pid)?;
            let label = if let Some(known) = self.known.get(&key) {
                known.clone()
            } else if visible.contains(&pid) {
                // name() resolves a PID. Keep the original handle through the
                // lookup and reject the entire sample if that execution ended.
                name(pid, &mut buf).unwrap_or_default()
            } else {
                continue;
            };
            process.check_running()?;
            apps.insert(key, label);
        }
        if console()? != session {
            return Err(Reason::Session);
        }
        if front != Front::read()? || !apps.contains_key(&expected) {
            return Err(Reason::Lost);
        }
        active.check_running()?;
        Ok(Frame {
            front: Some(expected),
            apps,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_unsubscribe_still_releases_every_registration_once() {
        use std::{cell::RefCell, rc::Rc};
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut releases = Releases::default();
        for index in 0..7 {
            let calls = calls.clone();
            releases.0.push(Box::new(move || {
                calls.borrow_mut().push(index);
                index != 4
            }));
        }
        assert!(!releases.close());
        drop(releases);
        assert_eq!(*calls.borrow(), [6, 5, 4, 3, 2, 1, 0]);
    }

    #[test]
    fn an_exited_process_cannot_supply_a_later_name() {
        use std::os::windows::{io::AsHandle, process::CommandExt};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        // Only the test binary is launched. No desktop inventory is collected.
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--list", "--exact", "no-such-test"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let handle = child.as_handle().try_clone_to_owned().unwrap();
        child.wait().unwrap();
        assert_eq!(Process(handle).check_running(), Err(Reason::Lost));
    }

    #[test]
    #[ignore = "requires an interactive Windows session for WTS subscriptions"]
    fn repeatedly_releases_the_wts_window_and_hooks() {
        for _ in 0..10 {
            let mut observer = Observer::start().expect("register");
            assert_eq!(observer._guards.0.len(), 7);
            assert!(observer._guards.close());
        }
    }
}
