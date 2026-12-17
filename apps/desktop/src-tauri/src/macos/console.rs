//! Local device trial for the separate, explicitly consented app timeline.
//! Never grants estimated activity time. No screen, title or input queries.
use crate::app_sessions::consent::Unavailable;
use core_foundation::{
    base::{CFType, TCFType},
    boolean::CFBoolean,
    dictionary::{CFDictionary, CFDictionaryRef},
    number::CFNumber,
    string::CFString,
};
use hhh_core::app_session::Reason;
use std::sync::OnceLock;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayIsAsleep(id: u32) -> u32;
}
unsafe extern "C" {
    fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
}

/// Decides whether this build may record apps on the running system.
/// `current` is read only when the build and architecture allow recording.
fn check(
    enabled: bool,
    arm: bool,
    compiled: &str,
    current: impl FnOnce() -> Option<String>,
) -> Result<(), Unavailable> {
    // Intel Macs cannot record apps with any build, so name that first.
    if !arm {
        return Err(Unavailable::UnsupportedArch);
    }
    if !enabled {
        return Err(Unavailable::BuildDisabled);
    }
    let Some(current) = current() else {
        return Err(Unavailable::OsUnknown);
    };
    if compiled.is_empty() {
        return Err(Unavailable::OsUnknown);
    }
    if current == compiled {
        Ok(())
    } else {
        Err(Unavailable::OsChanged {
            built: compiled.into(),
            current,
        })
    }
}
// Only short alphanumeric build identifiers (for example 26B123) leave here.
fn os_build() -> Option<String> {
    let mut buffer = [0u8; 128];
    let mut len = buffer.len();
    // SAFETY: read-only sysctl, bounded output and actual length checked below.
    if unsafe {
        libc::sysctlbyname(
            c"kern.osversion".as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    let value = buffer
        .get(..len)
        .and_then(|x| std::ffi::CStr::from_bytes_with_nul(x).ok())
        .and_then(|s| s.to_str().ok())?;
    (!value.is_empty() && value.len() <= 32 && value.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| value.to_owned())
}
pub(super) fn eligibility() -> Result<(), Unavailable> {
    static ELIGIBLE: OnceLock<Result<(), Unavailable>> = OnceLock::new();
    ELIGIBLE
        .get_or_init(|| {
            check(
                cfg!(feature = "mac-session-recording"),
                cfg!(target_arch = "aarch64"),
                option_env!("HHH_CHECKED_MAC_BUILD").unwrap_or(""),
                os_build,
            )
        })
        .clone()
}
#[cfg(test)]
pub(super) fn eligible() -> bool {
    eligibility().is_ok()
}

#[derive(Clone, Copy)]
struct Console {
    own: bool,
    logged_in: bool,
    on_console: bool,
    asleep: bool,
    locked: bool,
}
impl Console {
    fn check(self) -> Result<(), Reason> {
        if !self.own || !self.logged_in || !self.on_console {
            Err(Reason::Session)
        } else if self.locked {
            Err(Reason::Locked)
        } else if self.asleep {
            Err(Reason::Sleep)
        } else {
            Ok(())
        }
    }
}

pub(crate) fn console() -> Result<(), Reason> {
    // SAFETY: CoreGraphics returns a retained dictionary, or NULL outside
    // a GUI session. Its documented user and login keys are type-checked.
    let raw = unsafe { CGSessionCopyCurrentDictionary() };
    if raw.is_null() {
        return Err(Reason::Permission);
    }
    let dict: CFDictionary<CFString, CFType> = unsafe { CFDictionary::wrap_under_create_rule(raw) };
    let boolean = |key| {
        dict.find(CFString::from_static_string(key))
            .map(|value| {
                value
                    .downcast::<CFBoolean>()
                    .map(bool::from)
                    .ok_or(Reason::Permission)
            })
            .transpose()
    };
    let uid = dict
        .find(CFString::from_static_string("kCGSSessionUserIDKey"))
        .and_then(|value| value.downcast::<CFNumber>())
        .and_then(|n| n.to_i64())
        .ok_or(Reason::Permission)?;
    // SAFETY: scalar queries, no handles retained.
    let (user, display) = unsafe { (libc::getuid(), CGMainDisplayID()) };
    if display == 0 {
        return Err(Reason::Permission);
    }
    Console {
        own: uid == i64::from(user),
        logged_in: boolean("kCGSessionLoginDoneKey")? == Some(true),
        on_console: boolean("kCGSSessionOnConsoleKey")? == Some(true),
        asleep: unsafe { CGDisplayIsAsleep(display) } != 0,
        // Undocumented. On this build the key is absent on an unlocked
        // console. Also subscribe to lock boundaries and check both sides.
        locked: boolean("CGSSessionScreenIsLocked")?.unwrap_or(false),
    }
    .check()
}

// Darwin Instant excludes time asleep. The continuous counter includes it.
pub(crate) fn continuous_ms() -> u64 {
    // SAFETY: Darwin supports this scalar clock on all supported builds.
    unsafe { clock_gettime_nsec_np(libc::CLOCK_MONOTONIC_RAW) / 1_000_000 }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_local_build_can_record_on_its_checked_system() {
        use Unavailable::*;
        let os = |v: &str| {
            let v = v.to_owned();
            move || Some(v)
        };
        let unread = || -> Option<String> { panic!("read the OS build") };
        assert_eq!(check(false, true, "26B123", unread), Err(BuildDisabled));
        assert_eq!(check(true, false, "26B123", unread), Err(UnsupportedArch));
        assert_eq!(check(false, false, "", unread), Err(UnsupportedArch));
        assert_eq!(check(true, true, "26B123", || None), Err(OsUnknown));
        assert_eq!(check(true, true, "", os("26B123")), Err(OsUnknown));
        assert_eq!(
            check(true, true, "26B123", os("26B124")),
            Err(OsChanged {
                built: "26B123".into(),
                current: "26B124".into()
            })
        );
        assert_eq!(check(true, true, "26B123", os("26B123")), Ok(()));
        assert!(crate::activity_reason().is_some());
    }
    #[test]
    fn this_build_reports_why_it_cannot_record() {
        let expected = if !cfg!(target_arch = "aarch64") {
            Some(Unavailable::UnsupportedArch)
        } else if !cfg!(feature = "mac-session-recording") {
            Some(Unavailable::BuildDisabled)
        } else {
            None
        };
        if let Some(reason) = expected {
            assert_eq!(eligibility(), Err(reason));
        }
    }
    #[test]
    fn reject_incomplete_console_and_explicit_lock() {
        use Reason::*;
        let ok = Console {
            own: true,
            logged_in: true,
            on_console: true,
            asleep: false,
            locked: false,
        };
        assert_eq!(ok.check(), Ok(()));
        assert_eq!(Console { locked: true, ..ok }.check(), Err(Locked));
        assert_eq!(Console { own: false, ..ok }.check(), Err(Session));
        assert_eq!(
            Console {
                logged_in: false,
                ..ok
            }
            .check(),
            Err(Session)
        );
        assert_eq!(
            Console {
                on_console: false,
                ..ok
            }
            .check(),
            Err(Session)
        );
        assert_eq!(Console { asleep: true, ..ok }.check(), Err(Sleep));
    }
    #[test]
    #[ignore = "interactive local Mac only, no identifiers or app lists written"]
    fn live_mac_console() {
        assert_eq!(eligibility(), Ok(()));
        assert!(eligible());
        assert_eq!(console(), Ok(()));
        let before = continuous_ms();
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert!(continuous_ms() >= before + 79);
    }
}
