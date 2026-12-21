//! File-based login keychain shared with the CLI. The desktop must never open
//! a row of authorization dialogs while restoring projects or polling stores.
//! Only a deliberate action for a pending opaque ticket can request UI.
use super::Native;
use security_framework::{base::Error, os::macos::keychain::SecKeychain};
use std::{
    collections::VecDeque,
    sync::{Mutex, OnceLock},
};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, &'static str>;
// errSecInteractionNotAllowed (locked keychain), errSecAuthFailed
// (per-item legacy ACL), or errSecInteractionRequired.
const INTERACTION: &str = "key_interaction";
const LOCKED: &str = "key_unavailable";
static DESKTOP: OnceLock<Mutex<Queue>> = OnceLock::new();
// SecKeychain's interaction setting is process-wide. Serialize scoped changes
// with all our keychain operations, including the single interactive retry.
static ACCESS: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct Queue {
    next: u32,
    entries: VecDeque<Request>,
}
#[derive(Clone)]
struct Request {
    service: &'static str,
    account: String,
    ticket: u32,
    project: bool,
}

impl Queue {
    fn blocked(&mut self, service: &'static str, account: &str, project: bool) {
        if self
            .entries
            .iter()
            .any(|r| r.service == service && r.account == account)
        {
            return;
        }
        self.next = self.next.wrapping_add(1);
        self.entries.push_back(Request {
            service,
            account: account.to_owned(),
            ticket: self.next,
            project,
        });
    }
    fn select(&mut self, ticket: u32) -> Result<Request> {
        if self.entries.front().map(|r| r.ticket) != Some(ticket) {
            return Err("stale");
        }
        // Invalidate repeated clicks, including on cancellation.
        let mut req = self.entries.pop_front().ok_or("stale")?;
        self.next = self.next.wrapping_add(1);
        req.ticket = self.next;
        self.entries.push_back(req.clone());
        Ok(req)
    }
}

/// Call once before starting any desktop tasks. Command-line tools keep
/// their existing foreground interaction behavior.
pub fn defer_prompts() {
    DESKTOP.get_or_init(Mutex::default);
}

#[derive(serde::Serialize)]
pub struct Pending {
    count: usize,
    ticket: u32,
    project: bool,
}
pub fn pending() -> Option<Pending> {
    let q = DESKTOP.get()?.lock().ok()?;
    let r = q.entries.front()?;
    Some(Pending {
        count: q.entries.len(),
        ticket: r.ticket,
        project: r.project,
    })
}

fn quiet<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    let _guard = if SecKeychain::user_interaction_allowed().map_err(|_| LOCKED)? {
        Some(SecKeychain::disable_user_interaction().map_err(|_| LOCKED)?)
    } else {
        None
    };
    f()
}

pub(super) fn error(e: keyring::Error) -> &'static str {
    if let keyring::Error::PlatformFailure(source) = e
        && let Some(code) = source.downcast_ref::<Error>().map(|e| e.code())
        && matches!(code, -25308 | -25293 | -25315)
    {
        return INTERACTION;
    }
    LOCKED
}

pub(super) fn access<T>(store: &Native, id: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let Some(queue) = DESKTOP.get() else {
        return f().map_err(|e| if e == INTERACTION { LOCKED } else { e });
    };
    let _lock = ACCESS.lock().map_err(|_| LOCKED)?;
    let result = quiet(f);
    let mut q = queue.lock().map_err(|_| LOCKED)?;
    if matches!(result, Err(INTERACTION)) {
        q.blocked(store.0, id, store.1);
        return Err(LOCKED);
    }
    if result.is_ok() {
        q.entries
            .retain(|r| r.service != store.0 || r.account != id);
    }
    result
}

fn check(req: &Request) -> Result<()> {
    let entry = Native(req.service, req.project).entry(&req.account)?;
    let key = Zeroizing::new(entry.get_secret().map_err(error)?);
    if key.len() != 32 {
        return Err("key_invalid");
    }
    Ok(())
}

/// Verify a single legacy item. Never create, overwrite or hold a key for
/// a future call. An OS unlock can make other items readable too.
pub fn authorize(ticket: u32) -> Result<()> {
    let queue = DESKTOP.get().ok_or(LOCKED)?;
    retry(queue, ticket, check)
}

fn retry(
    queue: &Mutex<Queue>,
    ticket: u32,
    mut check: impl FnMut(&Request) -> Result<()>,
) -> Result<()> {
    let _lock = ACCESS.lock().map_err(|_| LOCKED)?;
    let request = queue.lock().map_err(|_| LOCKED)?.select(ticket)?;
    let attempt = quiet(|| check(&request));
    if attempt == Err(INTERACTION) {
        check(&request).map_err(|_| LOCKED)?;
    } else {
        attempt?;
    }
    let mut q = queue.lock().map_err(|_| LOCKED)?;
    quiet(|| {
        q.entries.retain(|r| check(r).is_err());
        Ok(())
    })?;
    if q.entries.iter().any(|r| r.ticket == request.ticket) {
        return Err("key_once");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seven_locked_databases_do_not_start_seven_dialogs() {
        let mut q = Queue::default();
        for _ in 0..3 {
            for index in 0..7 {
                q.blocked("test", &index.to_string(), true);
            }
        }
        assert_eq!(q.entries.len(), 7);
        let first = q.entries[0].ticket;
        assert_eq!(q.select(first).unwrap().account, "0");
        assert!(q.select(first).is_err());
        assert_eq!(q.entries[0].account, "1");
        assert_eq!(q.entries.len(), 7);
    }
    #[test]
    fn one_user_action_may_unlock_seven_items_but_never_prompts_for_the_other_six() {
        for unlocked in [0, 1, 7] {
            let mut q = Queue::default();
            for i in 0..7 {
                q.blocked("test", &i.to_string(), true);
            }
            let queue = Mutex::new(q);
            let mut prompts = 0;
            let result = retry(&queue, 1, |req| {
                if SecKeychain::user_interaction_allowed().unwrap() {
                    assert_eq!(req.account, "0");
                    prompts += 1;
                    return Ok(());
                }
                if prompts > 0 && req.account.parse::<usize>().unwrap() < unlocked {
                    Ok(())
                } else {
                    Err(INTERACTION)
                }
            });
            assert_eq!(prompts, 1);
            assert_eq!(
                result,
                if unlocked == 0 {
                    Err("key_once")
                } else {
                    Ok(())
                }
            );
            assert_eq!(queue.lock().unwrap().entries.len(), 7 - unlocked);
        }
    }

    #[test]
    fn cancellation_does_not_trigger_another_request() {
        let mut q = Queue::default();
        q.blocked("test", "a", true);
        q.blocked("test", "b", false);
        let queue = Mutex::new(q);
        let mut calls = 0;
        assert_eq!(
            retry(&queue, 1, |req| {
                assert_eq!(req.account, "a");
                calls += 1;
                Err(INTERACTION)
            }),
            Err(LOCKED)
        );
        assert_eq!(calls, 2);
        assert_eq!(retry(&queue, 1, |_| panic!("stale click")), Err("stale"));
        assert_eq!(queue.lock().unwrap().entries.len(), 2);
    }

    #[test]
    fn suppressed_access_is_not_a_missing_credential() {
        for code in [-25308, -25293, -25315] {
            assert_eq!(
                error(keyring::macos::decode_error(Error::from_code(code))),
                INTERACTION
            );
        }
        assert_eq!(error(keyring::Error::NoEntry), LOCKED);
    }
    #[test]
    fn interaction_setting_restored_even_on_error() {
        let _lock = ACCESS.lock().unwrap();
        let original = SecKeychain::user_interaction_allowed().unwrap();
        let result = quiet(|| {
            assert!(!SecKeychain::user_interaction_allowed().unwrap());
            quiet(|| {
                assert!(!SecKeychain::user_interaction_allowed().unwrap());
                Ok(())
            })?;
            assert!(!SecKeychain::user_interaction_allowed().unwrap());
            Err::<(), _>("test")
        });
        assert_eq!(result, Err("test"));
        assert_eq!(SecKeychain::user_interaction_allowed().unwrap(), original);
    }
}
