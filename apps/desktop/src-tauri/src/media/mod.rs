//! Window recording, the session timeline and timelapses.
//!
//! The platform-independent modules let both operating systems run
//! the same admission, timing and editing rules and the unit tests need no
//! screen access. Capture itself is built only with the `screen-recording`
//! feature; without it nothing here asks for a permission or starts work.

#![allow(dead_code)]

pub mod capture;
pub mod clock;
pub mod commands;
pub mod edit;
pub mod gate;
pub mod hub;
pub mod jobs;
#[cfg(all(any(windows, target_os = "macos"), feature = "screen-recording"))]
pub mod native_capture;
pub mod player;
pub mod recovery;
pub mod render;
pub mod run;
pub mod sampler;
pub mod service;
pub mod store;
pub mod timeline;

#[cfg(all(any(windows, target_os = "macos"), feature = "screen-recording"))]
pub mod native_render;

/// Whether this build can record windows at all.
pub const BUILT: bool = cfg!(feature = "screen-recording");

#[cfg(all(test, target_os = "macos", feature = "screen-recording"))]
mod demo_tests;
#[cfg(test)]
mod store_tests;
#[cfg(test)]
mod tests;
