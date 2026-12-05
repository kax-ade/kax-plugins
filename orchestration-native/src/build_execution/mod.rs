//! Real coordinated execution over durable custody and attributed native worktree sessions.
//! Configured check evidence is distinct from gameplay, judge scores and a guarded landing.
#[cfg(any(unix, windows))]
mod checks;
mod engine;
#[cfg(any(unix, windows))]
pub mod funding;
mod git_actions;
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
// Vision execution requires the native macOS or Windows capture producer.
mod judge;
mod landing_repair;
mod model;
mod native;
#[cfg(any(target_os = "macos", windows, test))]
mod proof_join;
#[cfg(any(target_os = "macos", windows))]
pub mod proofs;
mod report;
pub mod router;
mod scheduler;
mod store;
pub use model::{Check, Request};

#[cfg(test)]
mod tests;
