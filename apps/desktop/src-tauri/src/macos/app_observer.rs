use crate::app_sessions::observer::{Frame, Sample};
use hhh_core::app_session::{Execution, Reason};
use objc2_app_kit::*;
use objc2_foundation::{NSDistributedNotificationCenter, NSNotification, NSString};
use std::{
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};
pub const SCOPE: &str = "macos-regular-v1";
// Session loss, sleep and display sleep can overlap. A matching wake alone
// does not prove the console has unlocked.
#[derive(Default)]
struct Suspended(AtomicU32);
impl Suspended {
    fn update(&self, change: i32) {
        if change > 0 {
            self.0.fetch_or(change as u32, Ordering::SeqCst);
        } else if change < 0 {
            self.0.fetch_and(!change.unsigned_abs(), Ordering::SeqCst);
        }
    }
    fn reason(&self, verified: bool) -> Option<Reason> {
        let flags = self.0.load(Ordering::SeqCst);
        if flags & 1 != 0 {
            Some(Reason::Session)
        } else if flags & 6 != 0 {
            Some(Reason::Sleep)
        } else if flags & 8 != 0 || !verified {
            Some(Reason::Locked)
        } else {
            None
        }
    }
}
// LaunchServices does not always supply a launch date (notably for
// command-line launches). Use the kernel start time in that case. The tag
// keeps both identity spaces distinct. Neither PID nor time goes on disk.
pub(crate) fn start_token(app: &NSRunningApplication) -> Option<u128> {
    if let Some(ts) = app.launchDate().map(|d| d.timeIntervalSince1970())
        && ts.is_finite()
        && ts > 0.0
    {
        return Some(u128::from(ts.to_bits()));
    }
    let pid = app.processIdentifier();
    if pid <= 0 {
        return None;
    }
    let mut data = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of_val(&data) as i32;
    // SAFETY: fixed-size PROC_PIDTBSDINFO output. Use only the identity fields
    // after verifying the number of bytes and the requested process.
    let result = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            data.as_mut_ptr().cast(),
            size,
        )
    };
    if result != size {
        return None;
    }
    let info = unsafe { data.assume_init() };
    if info.pbi_pid != pid as u32
        || info.pbi_start_tvsec == 0
        || info.pbi_start_tvusec >= 1_000_000
        || app.isTerminated()
    {
        return None;
    }
    Some(1u128 << 127 | u128::from(info.pbi_start_tvsec) << 32 | u128::from(info.pbi_start_tvusec))
}
pub struct Observer {
    suspended: Arc<Suspended>,
    changes: Arc<AtomicU32>,
    remove: Vec<Box<dyn FnOnce()>>,
}
impl Drop for Observer {
    fn drop(&mut self) {
        for f in self.remove.drain(..) {
            f()
        }
    }
}
impl Observer {
    pub fn start() -> Option<Self> {
        if !super::recording_available() {
            return None;
        }
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let mut this = Self {
            changes: Default::default(),
            suspended: Default::default(),
            remove: vec![],
        };
        // SAFETY: framework notification names have static lifetime.
        for (name, boundary) in unsafe {
            [
                (NSWorkspaceDidActivateApplicationNotification, 0),
                (NSWorkspaceDidLaunchApplicationNotification, 0),
                (NSWorkspaceDidTerminateApplicationNotification, 0),
                (NSWorkspaceSessionDidResignActiveNotification, 1),
                (NSWorkspaceSessionDidBecomeActiveNotification, -1),
                (NSWorkspaceWillSleepNotification, 2),
                (NSWorkspaceDidWakeNotification, -2),
                (NSWorkspaceScreensDidSleepNotification, 4),
                (NSWorkspaceScreensDidWakeNotification, -4),
            ]
        } {
            let count = this.changes.clone();
            let suspended = this.suspended.clone();
            let block = block2::RcBlock::new(move |_: NonNull<NSNotification>| {
                suspended.update(boundary);
                count.fetch_add(if boundary != 0 { 2 } else { 1 }, Ordering::SeqCst);
            });
            // SAFETY: block captures only owned atomic state. Token removed once on drop.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
            };
            let owner = center.clone();
            this.remove.push(Box::new(move || unsafe {
                owner.removeObserver((*token).as_ref())
            }));
        }
        let locks = NSDistributedNotificationCenter::defaultCenter();
        for (name, change) in [
            ("com.apple.screenIsLocked", 8),
            ("com.apple.screenIsUnlocked", -8),
        ] {
            let count = this.changes.clone();
            let suspended = this.suspended.clone();
            let block = block2::RcBlock::new(move |_: NonNull<NSNotification>| {
                suspended.update(change);
                count.fetch_add(2, Ordering::SeqCst);
            });
            let name = NSString::from_str(name);
            // SAFETY: only atomics are captured. Unregister the retained token on drop.
            let token = unsafe {
                locks.addObserverForName_object_queue_usingBlock(Some(&name), None, None, &block)
            };
            let owner = locks.clone();
            this.remove.push(Box::new(move || unsafe {
                owner.removeObserver((*token).as_ref())
            }));
        }
        Some(this)
    }
    pub fn changed(&mut self) -> u32 {
        self.changes.swap(0, Ordering::SeqCst)
    }
    pub fn snapshot(&mut self) -> Sample {
        if let Some(reason) = self.suspended.reason(true) {
            return Err(reason);
        }
        super::console::console()?;
        objc2::rc::autoreleasepool(|_| {
            let ws = NSWorkspace::sharedWorkspace();
            let list = ws.runningApplications();
            let front = ws.frontmostApplication();
            let mut f = Frame {
                apps: Default::default(),
                front: None,
            };
            for i in 0..list.count() {
                let app = list.objectAtIndex(i);
                if app.isTerminated()
                    || app.activationPolicy() != NSApplicationActivationPolicy::Regular
                {
                    continue;
                }
                let pid = u32::try_from(app.processIdentifier()).map_err(|_| Reason::Lost)?;
                let start = start_token(&app).ok_or(Reason::Lost)?;
                let key = Execution {
                    session: 1,
                    pid,
                    start,
                };
                if front.as_ref() == Some(&app) {
                    f.front = Some(key)
                }
                f.apps.insert(
                    key,
                    app.localizedName()
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                );
            }
            if f.apps.is_empty() || front != ws.frontmostApplication() {
                return Err(Reason::Lost);
            }
            if let Some(reason) = self.suspended.reason(true) {
                return Err(reason);
            }
            super::console::console()?;
            Ok(f)
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlapping_suspend_reasons_block_until_verified() {
        let s = Suspended::default();
        s.update(1);
        s.update(2);
        assert_eq!(s.reason(false), Some(Reason::Session));
        s.update(-1);
        assert_eq!(s.reason(true), Some(Reason::Sleep));
        s.update(-2);
        assert_eq!(s.reason(false), Some(Reason::Locked));
        s.update(8);
        assert_eq!(s.reason(true), Some(Reason::Locked));
        s.update(-8);
        assert_eq!(s.reason(true), None);
    }
}
