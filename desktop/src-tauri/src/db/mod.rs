//! SQLite access layer. WAL mode, numbered migrations, and typed queries.

pub mod migrations;
pub mod queries;

use std::path::Path;

use rusqlite::Connection;
use thiserror::Error;

pub use migrations::{latest_version, migrate, LOCKED_DISTRACTION_KEYS};

#[derive(Debug, Error)]
pub enum DbError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database schema version {found} is newer than supported version {supported}")]
    UnsupportedSchema { found: i64, supported: i64 },
    #[error("invalid data: {0}")]
    Validation(String),
    #[error("amnesty already used in the last rolling 7 days")]
    AmnestyCooldown,
    #[error("database integrity check failed: {0}")]
    Integrity(String),
}

/// A migrated SQLite database handle. All timestamps are UTC epoch milliseconds.
#[derive(Debug)]
pub struct Db {
    conn: Connection,
}

impl Db {
    /// Open (creating if needed) and migrate `focus.db`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::from_connection(conn)
    }

    /// In-memory database for tests. WAL is not available for `:memory:`; callers
    /// that need to assert WAL use a temporary file database instead.
    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    fn from_connection(mut conn: Connection) -> Result<Self, DbError> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        migrate(&mut conn)?;
        Ok(Self { conn })
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    pub fn schema_version(&self) -> Result<i64, DbError> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?)
    }

    pub fn journal_mode(&self) -> Result<String, DbError> {
        Ok(self
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))?)
    }

    pub fn foreign_keys_enabled(&self) -> Result<bool, DbError> {
        Ok(self
            .conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0))?
            == 1)
    }

    /// Run `PRAGMA integrity_check` and fail unless it returns `ok`.
    pub fn check_integrity(&self) -> Result<(), DbError> {
        let result: String = self
            .conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        if result == "ok" {
            Ok(())
        } else {
            Err(DbError::Integrity(result))
        }
    }

    /// Write a consistent rollback snapshot using SQLite's online backup API.
    /// The snapshot is a normal SQLite file, never a proprietary archive.
    pub fn snapshot_to(&self, target: impl AsRef<Path>) -> Result<std::path::PathBuf, DbError> {
        let target = target.as_ref();
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if target.exists() {
            std::fs::remove_file(target)?;
        }
        self.conn.backup(rusqlite::MAIN_DB, target, None)?;
        Ok(target.to_path_buf())
    }
}
