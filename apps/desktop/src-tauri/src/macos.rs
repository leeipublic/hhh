//! NSWorkspace activation alone cannot exclude screen lock or sleep between
//! samples. Keep the time switch unavailable pending device validation of
//! lock, session, wake and permission-loss transitions. No event taps.
pub(crate) mod app_observer;
pub(crate) mod console;
/// Why the consented app timeline cannot run in this build on this system.
pub(crate) fn recording_unavailable() -> Option<crate::app_sessions::consent::Unavailable> {
    console::eligibility().err().or_else(|| {
        (console::continuous_ms() == 0)
            .then_some(crate::app_sessions::consent::Unavailable::OsUnknown)
    })
}
pub(crate) fn recording_available() -> bool {
    recording_unavailable().is_none()
}
/// Estimated activity time only. App session recording reports
/// [`recording_unavailable`] instead.
pub fn unavailable_reason() -> Option<&'static str> {
    Some("session_unverified")
}

#[cfg(test)]
mod tests {
    #[test]
    fn inactive_until_transition_signals_are_verified() {
        assert_eq!(super::unavailable_reason(), Some("session_unverified"));
    }
}

#[cfg(test)]
mod signals;
