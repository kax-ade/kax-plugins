//! Native custody for bounded automated game observations. Browser state remains
//! game-reported; only the native snapshot/PNG identities are trusted receipts.
mod model;
mod router;
mod runner;
mod store;
pub use model::*;
pub use router::Router;
pub use store::Store;
