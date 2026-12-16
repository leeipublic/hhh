//! NSWorkspace activation alone cannot exclude screen lock or sleep between
//! samples. Keep the time switch unavailable pending device validation of
//! lock, session, wake and permission-loss transitions. No event taps.
pub(crate) mod app_observer;
pub(crate) mod console;
pub(crate) fn recording_available() -> bool {
    console::eligible() && console::continuous_ms() > 0
}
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
