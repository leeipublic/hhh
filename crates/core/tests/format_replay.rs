//! Optional QA replay using the production reader with no fault injections.
use hhh_core::{import::ImportBatch, reader, scope::Scope, store::Store, watch::Tracker};
use std::{
    fs,
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant},
};

const KEY: [u8; 32] = [12; 32];

fn main() -> ExitCode {
    if let Some(exit) = reader::start() {
        return exit;
    }
    if let Some(dir) = std::env::var_os("HHH_QA_FORMAT_SAMPLES") {
        matrix::replay(dir.into());
    }
    if let Some(dir) = std::env::var_os("HHH_QA_DIAGNOSTICS") {
        diagnostics::replay(dir.into());
    }
    #[cfg(target_os = "macos")]
    if let Some(dir) = std::env::var_os("HHH_QA_RAPID_PACKAGES") {
        rapid_packages::replay(dir.into());
    }
    ExitCode::SUCCESS
}

#[path = "support/matrix.rs"]
mod matrix;

#[path = "support/diagnostics.rs"]
mod diagnostics;

#[cfg(target_os = "macos")]
#[path = "support/rapid_packages.rs"]
mod rapid_packages;
