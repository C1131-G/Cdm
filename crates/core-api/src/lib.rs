//! core-api: the only way any front end drives the engine (issue #18).
//!
//! Send versioned [`api::Command`]s to an [`engine::Engine`], read snapshots with
//! [`api::Query`], and learn about every change from the [`api::Event`] stream. This crate must
//! not depend on any UI crate; a test enforces that.

pub mod api;
pub mod engine;
pub mod power;
pub mod scheduler;
pub mod torrent;

pub use api::*;
pub use engine::{Engine, EngineConfig, EventStream};
pub use torrent::TorrentApi;

/// Crate name, used by the smoke test.
pub const CRATE: &str = "core-api";
