//! Frozen web previews. Callers pin and authorize an open workspace directory
//! for a local owner. The optional plugin's router binds that lifetime to the
//! connection, plugin generation, context and a separate native transport.
//!
//! A preview serves an immutable, bounded capture, never the live workspace. It
//! runs no project hooks or build commands. Changes require a new capture and a
//! deliberate reload. The HTTP origin is not a browser sandbox; its consumer must
//! isolate game content from Cadre's commands and deny external navigation.

#![cfg_attr(any(target_os = "macos", windows), allow(dead_code, unused_imports))]

pub(crate) mod fs_ops;
pub mod hidden_playtest;
mod pacing;
mod package_build;
mod phone;
pub mod router;
mod server;
pub(crate) mod snapshot;
mod values;
mod values_file;

pub use router::{Router, PLUGIN_ID};
pub use server::StaticPreview;
pub use snapshot::{Capture, CaptureInfo, SourceWatch};
