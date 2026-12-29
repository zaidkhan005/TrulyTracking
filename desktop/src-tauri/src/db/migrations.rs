//! Forward-only numbered migrations tracked with `PRAGMA user_version`.

use rusqlite::Connection;

use crate::db::DbError;

/// Each entry is one forward migration. Append only; never edit a shipped entry.
pub const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE raw_intervals (
    interval_id TEXT PRIMARY KEY,
    device_id TEXT NOT NULL,
    start_utc INTEGER NOT NULL,
    end_utc INTEGER NOT NULL,
    category TEXT NOT NULL CHECK (category IN (
        'study','utility','distraction','away_break','phone_leakage',
        'split_attention','sensor_offline','desk_paper','unclassified'
    )),
    app_or_domain TEXT NOT NULL,
    window_title TEXT,
    source TEXT NOT NULL CHECK (source IN (
        'live_desktop','live_camera','live_phone','usagestats_backfill','amnesty'
    )),
    CHECK (end_utc > start_utc)
);
CREATE INDEX idx_raw_intervals_time ON raw_intervals(start_utc, end_utc);
CREATE INDEX idx_raw_intervals_device_time ON raw_intervals(device_id, start_utc);

CREATE TABLE phone_glances (
    glance_id TEXT PRIMARY KEY,
    device_id TEXT NOT NULL,
    utc_ts INTEGER NOT NULL
);
CREATE INDEX idx_phone_glances_time ON phone_glances(utc_ts);

CREATE TABLE site_rules (
    rule_key TEXT PRIMARY KEY,
    type TEXT NOT NULL CHECK (type IN ('domain','app')),
    label TEXT NOT NULL CHECK (label IN ('Study','Utility','Distraction','Ignore')),
    soft_cap_min_per_hr INTEGER NOT NULL DEFAULT 0 CHECK (soft_cap_min_per_hr >= 0),
    locked INTEGER NOT NULL DEFAULT 0 CHECK (locked IN (0,1)),
    updated_utc INTEGER NOT NULL
);

CREATE TABLE course_shelf (
    playlist_or_video_id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    url TEXT NOT NULL,
    playlist_items_json TEXT,
    last_position_sec INTEGER NOT NULL DEFAULT 0 CHECK (last_position_sec >= 0),
    verified_watch_min REAL NOT NULL DEFAULT 0 CHECK (verified_watch_min >= 0),
    completed INTEGER NOT NULL DEFAULT 0 CHECK (completed IN (0,1)),
    updated_utc INTEGER NOT NULL
);

CREATE TABLE daily_summaries (
    study_date TEXT PRIMARY KEY,
    gross_desk_min REAL NOT NULL DEFAULT 0,
    away_breaks_min REAL NOT NULL DEFAULT 0,
    phone_leakage_min REAL NOT NULL DEFAULT 0,
    site_leakage_min REAL NOT NULL DEFAULT 0,
    sensor_offline_min REAL NOT NULL DEFAULT 0,
    true_net_focus_min REAL NOT NULL DEFAULT 0,
    focus_density_pct REAL NOT NULL DEFAULT 0,
    longest_flow_min REAL NOT NULL DEFAULT 0,
    phone_glances INTEGER NOT NULL DEFAULT 0,
    energy_tag TEXT,
    reconciled_utc INTEGER NOT NULL
);

CREATE TABLE amnesty_log (
    amnesty_id TEXT PRIMARY KEY,
    study_date TEXT NOT NULL,
    adjusted_min REAL NOT NULL CHECK (adjusted_min >= 0),
    reason TEXT NOT NULL,
    created_utc INTEGER NOT NULL
);
CREATE INDEX idx_amnesty_created ON amnesty_log(created_utc);
CREATE INDEX idx_amnesty_date ON amnesty_log(study_date);

CREATE TABLE paired_devices (
    device_id TEXT PRIMARY KEY,
    device_name TEXT NOT NULL,
    mdns_host TEXT,
    tailscale_ip TEXT,
    port INTEGER NOT NULL DEFAULT 4321,
    token TEXT NOT NULL,
    clock_offset_ms INTEGER NOT NULL DEFAULT 0,
    paired_utc INTEGER NOT NULL,
    last_seen_utc INTEGER
);

CREATE TABLE app_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

INSERT INTO site_rules (rule_key, type, label, soft_cap_min_per_hr, locked, updated_utc)
VALUES
    ('youtube.com', 'domain', 'Distraction', 0, 1, 0),
    ('youtu.be',    'domain', 'Distraction', 0, 1, 0);

INSERT INTO app_settings (key, value) VALUES
    ('logical_day_cutoff_hour', '4'),
    ('daytime_lock', 'false'),
    ('auto_backup_enabled', 'true'),
    ('auto_backup_hour', '4'),
    ('auto_backup_minute', '2'),
    ('pre_update_backup', 'true'),
    ('desk_paper_mode', 'false'),
    ('energy_tag_schema', 'High Energy|Steady|Tired|Burned Out');
"#];

/// Domains that can never be reclassified, even by importing a forged CSV.
pub const LOCKED_DISTRACTION_KEYS: [&str; 2] = ["youtube.com", "youtu.be"];

pub fn latest_version() -> i64 {
    MIGRATIONS.len() as i64
}

/// Apply all pending migrations atomically. Refuses databases from a newer app.
pub fn migrate(conn: &mut Connection) -> Result<i64, DbError> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let latest = latest_version();
    if current > latest {
        return Err(DbError::UnsupportedSchema {
            found: current,
            supported: latest,
        });
    }
    if current == latest {
        return Ok(current);
    }

    // Foreign keys and WAL cannot be changed inside a transaction.
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;",
    )?;

    for (index, sql) in MIGRATIONS.iter().enumerate() {
        let version = index as i64 + 1;
        if version <= current {
            continue;
        }
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(latest)
}
