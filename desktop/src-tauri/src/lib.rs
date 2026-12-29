//! FocusLedger core library.
//!
//! Milestone 1 contains the durable local store, deterministic rulebook,
//! interval-union reconciler, and the canonical 4-CSV backup engine. Later
//! milestones attach native sensors, overlays, the Clean Player, dashboard,
//! sync server, and updater around this core.

pub mod backup;
pub mod daemon;
pub mod db;
pub mod discovery;
pub mod drive;
pub mod model;
pub mod onboarding;
pub mod permissions;
pub mod policy;
pub mod reconciler;
pub mod rulebook;
pub mod sensors;
pub mod server;
#[cfg(feature = "desktop-shell")]
pub mod shell;
pub mod updater;
pub mod vision;

/// Application version shown in the tray and backup metadata.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// SQLite file name inside the OS app-data directory.
pub const DB_FILE_NAME: &str = "focus.db";
