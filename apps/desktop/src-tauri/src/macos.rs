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
    /// The app reports app recording as available exactly when this build
    /// may record on this system. CI sets `HHH_EXPECT_APP_RECORDING=1` on
    /// Apple Silicon with `mac-session-recording`, where the build script
    /// records the runner's own macOS build, so both must be true there.
    #[test]
    fn consent_available_matches_eligibility() {
        let dir = tempfile::tempdir().unwrap();
        let mut consent = crate::app_sessions::consent::Consent::default();
        consent.init(dir.path().join("absent.sqlite"));
        let status = serde_json::to_value(consent.status()).unwrap();
        let eligible = super::console::eligible() && super::console::continuous_ms() > 0;
        assert_eq!(status["available"], eligible);
        assert_eq!(status["unavailable"].is_null(), eligible);
        if std::env::var_os("HHH_EXPECT_APP_RECORDING").is_some_and(|v| v == "1") {
            assert!(eligible, "{}", status["unavailable"]);
        }
    }
}

#[cfg(test)]
mod signals;
