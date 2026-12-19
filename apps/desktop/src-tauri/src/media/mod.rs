//! Window recording, the session timeline and timelapses.
//!
//! The modules here are plain Rust with no platform calls, so both OSes run
//! the same admission, timing and editing rules and the unit tests need no
//! screen access. Capture itself is built only with the `screen-recording`
//! feature; without it nothing here asks for a permission or starts work.

// Parts are wired in step by step; the pure rules are tested first.
#![allow(dead_code)]

pub mod capture;
pub mod clock;
pub mod commands;
pub mod edit;
pub mod gate;
pub mod hub;
pub mod jobs;
#[cfg(all(target_os = "macos", feature = "screen-recording"))]
pub mod macos;
pub mod player;
pub mod recovery;
pub mod render;
pub mod run;
pub mod sampler;
pub mod service;
pub mod store;
pub mod timeline;

#[cfg(all(target_os = "macos", feature = "screen-recording"))]
pub mod macos_render;

/// Whether this build can record windows at all.
pub const BUILT: bool = cfg!(feature = "screen-recording");

#[cfg(all(test, target_os = "macos", feature = "screen-recording"))]
mod demo_tests;
#[cfg(test)]
mod store_tests;
#[cfg(test)]
mod tests;
