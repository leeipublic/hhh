//! Replay of WTS / foreground boundaries. Windows lab subscription below.
//! A one-shot console check remains insufficient to authorize measurement.
#[derive(Clone, Copy)]
struct Endpoint {
    session: u32,
    launch: u128,
    generation: u64,
    uptime: u64,
    input_tick: u32,
}
fn continuous(old: Endpoint, new: Endpoint) -> bool {
    old.session != u32::MAX
        && old.session == new.session
        && old.launch != 0
        && old.launch == new.launch
        && old.generation != 0
        && old.generation != u64::MAX
        && old.generation == new.generation
        && new.uptime > old.uptime
        && new.uptime - old.uptime <= 10_000
        && u32::try_from(new.uptime).is_ok()
        && old.input_tick != 0
        && u64::from(old.input_tick) <= old.uptime
        && new.input_tick >= old.input_tick
        && u64::from(new.input_tick) <= new.uptime
        && new.uptime - u64::from(old.input_tick) <= 300_000
}
#[test]
fn lost_session_pid_reuse_and_ambiguous_ticks_break_continuity() {
    let a = Endpoint {
        session: 2,
        launch: 1,
        generation: 1,
        uptime: 10000,
        input_tick: 9999,
    };
    let b = Endpoint { uptime: 15000, ..a };
    assert!(continuous(a, b));
    for next in [
        Endpoint { session: 3, ..b },
        Endpoint { launch: 2, ..b },
        Endpoint { generation: 3, ..b },
        Endpoint {
            input_tick: 20,
            ..b
        },
        Endpoint {
            input_tick: 16000,
            ..b
        },
        Endpoint { uptime: 20001, ..b },
    ] {
        assert!(!continuous(a, next));
    }
    assert!(!continuous(
        Endpoint {
            uptime: u32::MAX as u64,
            ..a
        },
        Endpoint {
            uptime: 1 << 32,
            ..b
        }
    ));
}

#[test]
fn idle_cutoff_and_resume_do_not_credit_an_unknown_gap() {
    let old = Endpoint {
        session: 1,
        launch: 1,
        generation: 1,
        uptime: 400_000,
        input_tick: 105_000,
    };
    let recent = Endpoint {
        uptime: 405_000,
        input_tick: 404_999,
        ..old
    };
    assert!(continuous(old, recent));
    assert!(!continuous(
        Endpoint {
            input_tick: 104_999,
            ..old
        },
        recent
    ));
    for invalid in [0, u64::MAX] {
        assert!(!continuous(
            Endpoint {
                generation: invalid,
                ..old
            },
            Endpoint {
                generation: invalid,
                ..recent
            }
        ));
    }
}

use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};

// Bind a token to a single subscription and process creation time.
fn launch_token(salt: &[u8; 16], pid: u32, created: u64) -> Option<u128> {
    if pid == 0 || created == 0 {
        return None;
    }
    let bytes = Sha256::new()
        .chain_update(salt)
        .chain_update(pid.to_le_bytes())
        .chain_update(created.to_le_bytes())
        .finalize();
    let token = u128::from_le_bytes(bytes[..16].try_into().ok()?);
    (token != 0).then_some(token)
}

struct Generation(AtomicU64);
impl Generation {
    const fn new() -> Self {
        Self(AtomicU64::new(1))
    }
    fn interrupt(&self) {
        let _ = self
            .0
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_add(1));
    }
    fn read(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    // Apply the same before/after check to registration and sampling. A
    // failed read is itself a boundary, including an entirely absent HWND.
    fn guard<T: Eq, R>(
        &self,
        mut identify: impl FnMut() -> Option<T>,
        work: impl FnOnce(u64, &T) -> Option<R>,
    ) -> Option<R> {
        let generation = self.read();
        let accepted = (|| {
            let before = identify()?;
            let value = work(generation, &before)?;
            let after = identify()?;
            (before == after && generation != u64::MAX && self.read() == generation)
                .then_some(value)
        })();
        if accepted.is_none() {
            self.interrupt();
        }
        accepted
    }
}

// The owning thread releases every successful registration in reverse
// order, even on partial setup failure or when one cleanup call fails.
#[derive(Default)]
struct Releases(Vec<Box<dyn FnOnce() -> bool>>);
impl Releases {
    fn finish(&mut self) -> bool {
        let mut ok = true;
        while let Some(release) = self.0.pop() {
            ok &= release();
        }
        ok
    }
}
impl Drop for Releases {
    fn drop(&mut self) {
        self.finish();
    }
}

#[test]
fn registration_loss_mid_read_change_and_sub_tick_round_trip_break_the_chain() {
    let generation = Generation::new();
    let launch = launch_token(&[1; 16], 7, 42).unwrap();
    assert_ne!(Some(launch), launch_token(&[1; 16], 7, 43));
    assert_ne!(Some(launch), launch_token(&[2; 16], 7, 42));
    assert_eq!(launch_token(&[1; 16], 7, 0), None);
    let endpoint = |uptime| {
        generation
            .guard(
                || Some(1),
                |n, _| {
                    Some(Endpoint {
                        session: 7,
                        launch,
                        generation: n,
                        uptime,
                        input_tick: uptime as u32 - 1,
                    })
                },
            )
            .unwrap()
    };
    for _ in 0..10 {
        let before = endpoint(5000);
        assert!(continuous(before, endpoint(10000)));
        generation.interrupt();
        generation.interrupt();
        assert!(!continuous(before, endpoint(10000)));
        let stale = endpoint(10000);
        assert!(
            generation
                .guard(
                    || Some(1),
                    |_, _| {
                        generation.interrupt();
                        Some(())
                    }
                )
                .is_none()
        );
        assert!(!continuous(stale, endpoint(15000)));
        let mut changed = [1, 2].into_iter();
        assert!(
            generation
                .guard(|| changed.next(), |_, _| Some(()))
                .is_none()
        );
        assert!(generation.guard(|| None::<u64>, |_, _| Some(())).is_none());
        assert!(generation.guard(|| Some(1), |_, _| None::<()>).is_none());
    }
    generation.0.store(u64::MAX, Ordering::SeqCst);
    generation.interrupt();
    assert!(generation.guard(|| Some(1), |_, _| Some(())).is_none());
}

#[test]
fn release_rollback_covers_every_partial_subscription() {
    use std::{cell::RefCell, rc::Rc};
    for count in 0..=4 {
        let seen = Rc::new(RefCell::new(Vec::new()));
        {
            let mut registered = Releases::default();
            for i in 0..count {
                let seen = seen.clone();
                registered.0.push(Box::new(move || {
                    seen.borrow_mut().push(i);
                    i != 2
                }));
            }
            if count == 4 {
                assert!(!registered.finish());
                assert!(registered.finish());
            }
        }
        assert_eq!(*seen.borrow(), (0..count).rev().collect::<Vec<_>>());
    }
}

// Lab only. Dedicated thread, invisible top-level window for broadcasts,
// foreground transition events only. No input hooks, titles or UI access.
#[cfg(windows)]
mod wts {
    use super::{Endpoint, Generation, Releases, continuous, launch_token};
    use crate::windows::{session, snapshot};
    use std::{
        ptr::{null, null_mut},
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::{FILETIME, HWND, LPARAM, LRESULT, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            RemoteDesktop::*,
            Threading::{GetCurrentProcess, GetProcessTimes},
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            WindowsAndMessaging::*,
        },
    };

    static EVENTS: Generation = Generation::new();
    unsafe extern "system" fn foreground(
        _: HWINEVENTHOOK,
        event: u32,
        _: HWND,
        _: i32,
        _: i32,
        _: u32,
        _: u32,
    ) {
        if event == EVENT_SYSTEM_FOREGROUND {
            EVENTS.interrupt();
        }
    }
    unsafe extern "system" fn boundary(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if matches!(
            msg,
            WM_WTSSESSION_CHANGE | WM_POWERBROADCAST | WM_TIMECHANGE | WM_ENDSESSION | WM_DESTROY
        ) {
            EVENTS.interrupt();
        }
        // SAFETY: pass the original window procedure arguments through.
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }

    fn unlocked(id: u32) -> bool {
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

    fn identity() -> Option<(u32, HWND, u32)> {
        pump()?;
        let id = session(std::process::id())?;
        // SAFETY: writable scalar, no window text, no foreign process opened.
        unsafe {
            if id == u32::MAX || WTSGetActiveConsoleSessionId() != id || !unlocked(id) {
                return None;
            }
            let hwnd = GetForegroundWindow();
            let mut pid = 0;
            if hwnd.is_null()
                || GetWindowThreadProcessId(hwnd, &mut pid) == 0
                || pid == 0
                || session(pid) != Some(id)
            {
                return None;
            }
            Some((id, hwnd, pid))
        }
    }

    // Only this test process may supply an execution token. The pseudo
    // handle refers to this process and must not be closed.
    fn current_launch(salt: &[u8; 16]) -> Option<u128> {
        let mut created = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: all four FILETIME outputs are writable and disjoint.
        if unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut created,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        } == 0
        {
            return None;
        }
        launch_token(
            salt,
            std::process::id(),
            (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime),
        )
    }

    struct WinSignals {
        hwnd: HWND,
        releases: Releases,
        salt: [u8; 16],
        session: u32,
    }
    impl WinSignals {
        fn open() -> Option<Self> {
            let mut salt = [0; 16];
            getrandom::fill(&mut salt).ok()?;
            EVENTS.interrupt();
            EVENTS.guard(identity, |_, &(session, _, _)| {
                let mut releases = Releases::default();
                // SAFETY: static callbacks retain no borrowed pointers. The
                // non-Send release stack outlives the window and registrations.
                let hwnd = unsafe {
                    let class = windows_sys::w!("HHH.Test.SessionSignals");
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
                    let hook = SetWinEventHook(
                        EVENT_SYSTEM_FOREGROUND,
                        EVENT_SYSTEM_FOREGROUND,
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
                    hwnd
                };
                Some(Self {
                    hwnd,
                    releases,
                    salt,
                    session,
                })
            })
        }

        fn sample(&self) -> Option<Endpoint> {
            EVENTS.guard(identity, |generation, &(id, _, pid)| {
                if pid != std::process::id() || id != self.session {
                    return None;
                }
                let launch = current_launch(&self.salt)?;
                let (current, console, front, uptime, input_tick) = snapshot()?;
                if (current, console, front) != (id, id, id)
                    || input_tick == 0
                    || input_tick > u32::try_from(uptime).ok()?
                {
                    return None;
                }
                Some(Endpoint {
                    session: id,
                    launch,
                    generation,
                    uptime,
                    input_tick,
                })
            })
        }
        fn wait(&self, period: Duration) -> Option<()> {
            let end = Instant::now() + period;
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                // SAFETY: no handle array, zero handles. This thread owns
                // the window and pumps the queue between sampling ticks.
                match unsafe {
                    MsgWaitForMultipleObjectsEx(
                        0,
                        null(),
                        left.as_millis() as u32 + 1,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE,
                    )
                } {
                    WAIT_TIMEOUT | WAIT_OBJECT_0 if pump().is_some() => (),
                    _ => {
                        EVENTS.interrupt();
                        return None;
                    }
                }
            }
            Some(())
        }
    }

    #[test]
    #[ignore = "requires Windows interactive unlocked console"]
    fn register_query_and_unregister() {
        for index in 0..10 {
            let mut observer = WinSignals::open().expect("WTS and foreground registration");
            assert!(current_launch(&observer.salt).is_some());
            // Exercise actual dispatch to this invisible window only. This
            // is not an OS lock/suspend or a proof of delivery by Windows.
            let before = EVENTS.read();
            for (message, reason) in [
                (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK),
                (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK),
                (WM_POWERBROADCAST, PBT_APMSUSPEND),
                (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC),
            ] {
                // SAFETY: HWND belongs to this test thread. Only integer
                // message parameters are supplied and no pointers retained.
                unsafe {
                    SendMessageW(
                        observer.hwnd,
                        message,
                        reason as usize,
                        if message == WM_WTSSESSION_CHANGE {
                            observer.session as isize
                        } else {
                            0
                        },
                    );
                }
            }
            assert!(EVENTS.read() >= before + 4);
            if index == 0 {
                let first = observer.sample();
                observer.wait(Duration::from_secs(5)).expect("message pump");
                let second = observer.sample();
                if let (Some(a), Some(b)) = (first, second)
                    && a.generation != b.generation
                {
                    assert!(!continuous(a, b));
                }
            }
            assert!(observer.releases.finish());
        }
        assert!(crate::windows::unavailable_reason().is_some());
    }
}
