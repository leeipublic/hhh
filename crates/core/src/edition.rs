//! Install identifiers chosen by the binary. The engine never assumes one.
//!
//! Each binary installs its edition once at startup, before any store access.
//! Until then every call that needs the keychain service or the records folder
//! fails with `edition_unset` instead of guessing a location.
use std::{path::Component, path::Path, sync::OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edition {
    /// Keychain service, also the prefix of every project credential name.
    pub keychain_service: &'static str,
    /// Folder under the platform data directory that holds `records`.
    pub records_folder: &'static str,
}

/// For tests only. Never install it in a shipped binary.
#[doc(hidden)]
pub const TEST: Edition = Edition {
    keychain_service: "hhh.test.project.v1",
    records_folder: "hhh-test",
};

static CURRENT: OnceLock<Edition> = OnceLock::new();

/// Call once before any store access. Installing the same value again is a
/// no-op; a different value is an error and leaves the first one in place.
pub fn install(edition: Edition) -> Result<(), &'static str> {
    install_into(&CURRENT, edition)
}

/// The installed edition. There is no default.
pub fn current() -> Result<&'static Edition, &'static str> {
    CURRENT.get().ok_or("edition_unset")
}

fn install_into(cell: &OnceLock<Edition>, edition: Edition) -> Result<(), &'static str> {
    // The folder must name exactly one directory under the platform data directory.
    let mut parts = Path::new(edition.records_folder).components();
    let single = matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none();
    if !single || edition.keychain_service.is_empty() {
        return Err("edition_invalid");
    }
    if *cell.get_or_init(|| edition) == edition {
        Ok(())
    } else {
        Err("edition_conflict")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_edition_stays_and_a_different_one_is_refused() {
        let cell = OnceLock::new();
        assert_eq!(install_into(&cell, TEST), Ok(()));
        assert_eq!(install_into(&cell, TEST), Ok(()));
        let other = Edition {
            keychain_service: "other.service",
            ..TEST
        };
        assert_eq!(install_into(&cell, other), Err("edition_conflict"));
        let other = Edition {
            records_folder: "other",
            ..TEST
        };
        assert_eq!(install_into(&cell, other), Err("edition_conflict"));
        assert_eq!(cell.get(), Some(&TEST));
    }

    #[test]
    fn folders_outside_one_child_directory_are_refused() {
        for folder in ["", ".", "..", "a/b", "/abs", "a/..", "./a"] {
            let cell = OnceLock::new();
            let edition = Edition {
                records_folder: folder,
                ..TEST
            };
            assert_eq!(
                install_into(&cell, edition),
                Err("edition_invalid"),
                "{folder}"
            );
            assert_eq!(cell.get(), None);
        }
        let cell = OnceLock::new();
        let edition = Edition {
            keychain_service: "",
            ..TEST
        };
        assert_eq!(install_into(&cell, edition), Err("edition_invalid"));
    }
}
