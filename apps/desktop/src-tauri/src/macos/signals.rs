//! Test-only macOS adapter. NSWorkspace cannot prove initial unlock or
//! absence of intervening locks. Native samples always have Unknown session.
//! No window titles, input events, foreign app identifiers or disk writes.
use hhh_core::activity::{Activity, AppId, Execution, Interval, Sample, Session};
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_foundation::{NSDate, NSNotification, NSNotificationCenter, NSTimeZone};
use sha2::{Digest, Sha256};
use std::{
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event: u32) -> f64;
}

fn idle_ms(seconds: f64) -> Option<u64> {
    let ms = (seconds * 1000.).ceil();
    (seconds >= 0. && ms < u64::MAX as f64).then_some(ms as u64)
}

// Only the test executable can be selected. No stable device/app identity
// is minted. LaunchServices may not have a launch date for a CLI process.
fn own_execution(front: &NSRunningApplication, app: AppId) -> Option<Execution> {
    let own = NSRunningApplication::currentApplication();
    if front != &*own || own.isTerminated() {
        return None;
    }
    let start = own.launchDate()?.timeIntervalSince1970();
    if !start.is_finite() || start <= 0. {
        return None;
    }
    let digest = Sha256::new()
        .chain_update(app.0)
        .chain_update(std::process::id().to_le_bytes())
        .chain_update(start.to_le_bytes())
        .finalize();
    let launch = u128::from_le_bytes(digest[..16].try_into().ok()?);
    (launch != 0).then_some(Execution { app, launch })
}

fn front() -> Option<Retained<NSRunningApplication>> {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .filter(|app| !app.isTerminated())
}

// Keep only a generation in callbacks. Saturation permanently disables
// this subscription instead of wrapping back to a valid generation.
fn interrupt(generation: &AtomicU64) {
    let _ = generation.try_update(Ordering::SeqCst, Ordering::SeqCst, |g| g.checked_add(1));
}

struct Boundaries {
    generation: Arc<AtomicU64>,
    unsubscribe: Vec<Box<dyn FnOnce()>>,
}
impl Drop for Boundaries {
    fn drop(&mut self) {
        for remove in self.unsubscribe.drain(..) {
            remove();
        }
    }
}
impl Boundaries {
    fn subscribe(center: &NSNotificationCenter, clock: &NSNotificationCenter) -> Self {
        use objc2_app_kit::*;
        use objc2_foundation::{
            NSSystemClockDidChangeNotification, NSSystemTimeZoneDidChangeNotification,
        };
        let mut this = Self {
            generation: Arc::new(AtomicU64::new(1)),
            unsubscribe: Vec::new(),
        };
        // SAFETY: immutable AppKit/Foundation notification names are framework globals.
        for (source, name) in unsafe {
            [
                (center, NSWorkspaceDidActivateApplicationNotification),
                (center, NSWorkspaceDidDeactivateApplicationNotification),
                (center, NSWorkspaceSessionDidBecomeActiveNotification),
                (center, NSWorkspaceSessionDidResignActiveNotification),
                (center, NSWorkspaceWillSleepNotification),
                (center, NSWorkspaceDidWakeNotification),
                (center, NSWorkspaceScreensDidSleepNotification),
                (center, NSWorkspaceScreensDidWakeNotification),
                (center, NSWorkspaceWillPowerOffNotification),
                (center, NSWorkspaceActiveSpaceDidChangeNotification),
                (clock, NSSystemClockDidChangeNotification),
                (clock, NSSystemTimeZoneDidChangeNotification),
            ]
        } {
            let counter = this.generation.clone();
            let invalidate = block2::RcBlock::new(move |_: NonNull<NSNotification>| {
                interrupt(&counter);
            });
            // SAFETY: the copied block retains only thread-safe atomic state.
            let token = unsafe {
                source.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    None,
                    None,
                    &invalidate,
                )
            };
            let observer = objc2::Message::retain(source);
            this.unsubscribe.push(Box::new(move || {
                // SAFETY: remove exactly the token issued by this center.
                unsafe { observer.removeObserver((*token).as_ref()) };
            }));
        }
        this
    }
    fn current(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }
}

struct MacSignals {
    boundaries: Boundaries,
    origin: Instant,
    app: AppId,
    delivered: Option<u64>,
}
struct Endpoint {
    subscription: AppId,
    generation: u64,
    sample: Sample,
}

impl MacSignals {
    fn open() -> Option<Self> {
        autoreleasepool(|_| {
            Self::register(
                &NSWorkspace::sharedWorkspace().notificationCenter(),
                &NSNotificationCenter::defaultCenter(),
                front,
            )
        })
    }

    fn register<T: Eq>(
        workspace: &NSNotificationCenter,
        clock: &NSNotificationCenter,
        mut identify: impl FnMut() -> Option<T>,
    ) -> Option<Self> {
        let mut app = AppId([0; 32]);
        getrandom::fill(&mut app.0).ok()?;
        let before = identify()?;
        let boundaries = Boundaries::subscribe(workspace, clock);
        let after = identify()?;
        if before != after || boundaries.current() != 1 {
            return None;
        }
        Some(Self {
            boundaries,
            origin: Instant::now(),
            app,
            delivered: None,
        })
    }

    fn sample(&self) -> Option<Endpoint> {
        autoreleasepool(|_| {
            self.capture(front, |active| {
                // SAFETY: CGEventSource.h combined session (0), any input (~0).
                // Query only elapsed seconds, with no input hook or event data.
                let idle = idle_ms(unsafe { CGEventSourceSecondsSinceLastEventType(0, u32::MAX) })?;
                let now = NSDate::date();
                let local = now.timeIntervalSince1970()
                    + NSTimeZone::localTimeZone().secondsFromGMTForDate(&now) as f64;
                if !local.is_finite() {
                    return None;
                }
                let selected = own_execution(active, self.app);
                Some(Sample {
                    frontmost: selected,
                    session: Session::Unknown,
                    monotonic_ms: self.origin.elapsed().as_millis().try_into().ok()?,
                    idle_ms: selected.map(|_| idle),
                    local_ms: (local * 1000.).floor() as i64,
                })
            })
        })
    }

    fn capture<T: Eq>(
        &self,
        mut identify: impl FnMut() -> Option<T>,
        read: impl FnOnce(&T) -> Option<Sample>,
    ) -> Option<Endpoint> {
        let generation = self.boundaries.current();
        let result = (|| {
            let before = identify()?;
            let sample = read(&before)?;
            let after = identify()?;
            (before == after && generation != u64::MAX && generation == self.boundaries.current())
                .then_some(Endpoint {
                    subscription: self.app,
                    generation,
                    sample,
                })
        })();
        if result.is_none() {
            interrupt(&self.boundaries.generation);
        }
        result
    }

    // A callback can invalidate a reading after it was queued, including
    // while the core computes the candidate. Never commit a stale interval.
    fn deliver(&mut self, clock: &mut Activity, endpoint: Option<Endpoint>) -> Option<Interval> {
        if let Some(tick) = endpoint
            && tick.subscription == self.app
            && tick.generation == self.boundaries.current()
        {
            if self.delivered.replace(tick.generation) != Some(tick.generation) {
                clock.interrupt();
            }
            let interval = clock.sample(tick.sample);
            if tick.generation == self.boundaries.current() {
                return interval;
            }
        }
        self.delivered = None;
        clock.interrupt();
        None
    }
}

#[path = "signal_tests.rs"]
mod tests;
