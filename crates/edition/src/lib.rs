//! Identifiers of this edition. They tell installations apart and keep
//! existing installations readable. Every binary installs the keychain service
//! and the records folder into the engine before it touches a store.

/// Product name shown by the desktop app.
pub const APP_NAME: &str = "hhh Offline";
/// Bundle identifier of the desktop app.
pub const BUNDLE_ID: &str = "zone.hhh.offline";
/// Keychain service and prefix of every project credential name.
pub const KEYCHAIN_SERVICE: &str = "hhh.offline.project.v1";
/// Folder under the platform data directory that holds `records`.
pub const RECORDS_FOLDER: &str = "hhh-offline";

/// Whether a desktop build with this bundle identifier belongs to this
/// edition. The desktop app refuses to start otherwise, so a build that lost
/// its identity can never open another edition's records or credentials.
pub fn accepts_identifier(id: &str) -> bool {
    id == BUNDLE_ID
}

/// The engine edition of these identifiers, for `hhh_core::edition::install`.
/// Both binaries take it from here, so the two fields are named in one place
/// and this crate still needs no dependency. The caller must depend on
/// `hhh-core`.
#[macro_export]
macro_rules! edition {
    () => {
        ::hhh_core::edition::Edition {
            keychain_service: $crate::KEYCHAIN_SERVICE,
            records_folder: $crate::RECORDS_FOLDER,
        }
    };
}
