//! Typed queries for every table in the canonical data model.

use rusqlite::{params, OptionalExtension, Row};

use crate::db::{Db, DbError};
use crate::model::{
    AmnestyEntry, CourseItem, DailySummary, PairedDevice, PhoneGlance, RawInterval, RuleLabel,
    RuleType, SiteRule,
};
use crate::rulebook::{normalize_domain, normalize_rule_key};

fn parse_bool(value: i64) -> bool {
    value != 0
}

fn row_to_interval(row: &Row<'_>) -> rusqlite::Result<RawInterval> {
    let category: String = row.get(4)?;
    let source: String = row.get(7)?;
    Ok(RawInterval {
        interval_id: row.get(0)?,
        device_id: row.get(1)?,
        start_utc: row.get(2)?,
        end_utc: row.get(3)?,
        category: category.parse().map_err(|e: String| {
            rusqlite::Error::FromSqlConversionFailure(
                4,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            )
        })?,
        app_or_domain: row.get(5)?,
        window_title: row.get(6)?,
        source: source.parse().map_err(|e: String| {
            rusqlite::Error::FromSqlConversionFailure(
                7,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            )
        })?,
    })
}

fn row_to_rule(row: &Row<'_>) -> rusqlite::Result<SiteRule> {
    let rule_type: String = row.get(1)?;
    let label: String = row.get(2)?;
    Ok(SiteRule {
        rule_key: row.get(0)?,
        rule_type: rule_type.parse().map_err(|e: String| {
            rusqlite::Error::FromSqlConversionFailure(
                1,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            )
        })?,
        label: label.parse().map_err(|e: String| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            )
        })?,
        soft_cap_min_per_hr: row.get(3)?,
        locked: parse_bool(row.get::<_, i64>(4)?),
        updated_utc: row.get(5)?,
    })
}

fn row_to_course(row: &Row<'_>) -> rusqlite::Result<CourseItem> {
    Ok(CourseItem {
        playlist_or_video_id: row.get(0)?,
        title: row.get(1)?,
        url: row.get(2)?,
        playlist_items_json: row.get(3)?,
        last_position_sec: row.get(4)?,
        verified_watch_min: row.get(5)?,
        completed: parse_bool(row.get::<_, i64>(6)?),
        updated_utc: row.get(7)?,
    })
}

fn row_to_summary(row: &Row<'_>) -> rusqlite::Result<DailySummary> {
    Ok(DailySummary {
        study_date: row.get(0)?,
        gross_desk_min: row.get(1)?,
        away_breaks_min: row.get(2)?,
        phone_leakage_min: row.get(3)?,
        site_leakage_min: row.get(4)?,
        sensor_offline_min: row.get(5)?,
        true_net_focus_min: row.get(6)?,
        focus_density_pct: row.get(7)?,
        longest_flow_min: row.get(8)?,
        phone_glances: row.get(9)?,
        energy_tag: row.get(10)?,
        reconciled_utc: row.get(11)?,
    })
}

fn row_to_paired_device(row: &Row<'_>) -> rusqlite::Result<PairedDevice> {
    Ok(PairedDevice {
        device_id: row.get(0)?,
        device_name: row.get(1)?,
        mdns_host: row.get(2)?,
        tailscale_ip: row.get(3)?,
        port: row.get::<_, i64>(4)? as u16,
        token: row.get(5)?,
        clock_offset_ms: row.get(6)?,
        paired_utc: row.get(7)?,
        last_seen_utc: row.get(8)?,
    })
}

impl Db {
    // ------------------------------------------------------------------
    // Raw intervals
    // ------------------------------------------------------------------

    pub fn upsert_raw_interval(&self, interval: &RawInterval) -> Result<(), DbError> {
        interval.validate().map_err(DbError::Validation)?;
        self.conn.execute(
            "INSERT INTO raw_intervals
                (interval_id, device_id, start_utc, end_utc, category, app_or_domain, window_title, source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(interval_id) DO UPDATE SET
                device_id = excluded.device_id,
                start_utc = excluded.start_utc,
                end_utc = excluded.end_utc,
                category = excluded.category,
                app_or_domain = excluded.app_or_domain,
                window_title = excluded.window_title,
                source = excluded.source",
            params![
                interval.interval_id,
                interval.device_id,
                interval.start_utc,
                interval.end_utc,
                interval.category.as_str(),
                interval.app_or_domain,
                interval.window_title,
                interval.source.as_str(),
            ],
        )?;
        Ok(())
    }

    pub fn list_raw_intervals(&self) -> Result<Vec<RawInterval>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT interval_id, device_id, start_utc, end_utc, category, app_or_domain,
                    window_title, source
             FROM raw_intervals
             ORDER BY start_utc, end_utc, interval_id",
        )?;
        let rows = stmt.query_map([], row_to_interval)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Intervals that overlap `[start_utc, end_utc)` in stored (unaligned) time.
    pub fn raw_intervals_overlapping(
        &self,
        start_utc: i64,
        end_utc: i64,
    ) -> Result<Vec<RawInterval>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT interval_id, device_id, start_utc, end_utc, category, app_or_domain,
                    window_title, source
             FROM raw_intervals
             WHERE end_utc > ?1 AND start_utc < ?2
             ORDER BY start_utc, end_utc, interval_id",
        )?;
        let rows = stmt.query_map(params![start_utc, end_utc], row_to_interval)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn delete_raw_interval(&self, interval_id: &str) -> Result<bool, DbError> {
        Ok(self.conn.execute(
            "DELETE FROM raw_intervals WHERE interval_id = ?1",
            [interval_id],
        )? > 0)
    }

    // ------------------------------------------------------------------
    // Phone glances
    // ------------------------------------------------------------------

    pub fn add_phone_glance(&self, glance: &PhoneGlance) -> Result<(), DbError> {
        if glance.glance_id.trim().is_empty() || glance.device_id.trim().is_empty() {
            return Err(DbError::Validation(
                "glance_id and device_id must not be empty".into(),
            ));
        }
        self.conn.execute(
            "INSERT INTO phone_glances (glance_id, device_id, utc_ts) VALUES (?1, ?2, ?3)
             ON CONFLICT(glance_id) DO UPDATE SET device_id = excluded.device_id, utc_ts = excluded.utc_ts",
            params![glance.glance_id, glance.device_id, glance.utc_ts],
        )?;
        Ok(())
    }

    pub fn list_phone_glances(&self) -> Result<Vec<PhoneGlance>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT glance_id, device_id, utc_ts FROM phone_glances ORDER BY utc_ts, glance_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(PhoneGlance {
                glance_id: row.get(0)?,
                device_id: row.get(1)?,
                utc_ts: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn clear_phone_glances(&self) -> Result<(), DbError> {
        self.conn.execute("DELETE FROM phone_glances", [])?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Site rules
    // ------------------------------------------------------------------

    pub fn upsert_site_rule(&self, rule: &SiteRule) -> Result<(), DbError> {
        let mut rule = rule.clone();
        rule.rule_key = normalize_rule_key(&rule.rule_key, rule.rule_type);
        // Never allow a caller to unlock the YouTube quarantine.
        if let Some(protected) = crate::rulebook::protected_rule(&rule.rule_key, rule.updated_utc) {
            rule = protected;
        }
        rule.validate().map_err(DbError::Validation)?;
        self.conn.execute(
            "INSERT INTO site_rules (rule_key, type, label, soft_cap_min_per_hr, locked, updated_utc)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(rule_key) DO UPDATE SET
                type = excluded.type,
                label = excluded.label,
                soft_cap_min_per_hr = excluded.soft_cap_min_per_hr,
                locked = excluded.locked,
                updated_utc = excluded.updated_utc",
            params![
                rule.rule_key,
                rule.rule_type.as_str(),
                rule.label.as_str(),
                rule.soft_cap_min_per_hr,
                if rule.locked { 1 } else { 0 },
                rule.updated_utc,
            ],
        )?;
        Ok(())
    }

    /// Classify a newly observed app/domain and persist the user's choice.
    pub fn classify_subject(
        &self,
        subject: &str,
        rule_type: RuleType,
        label: RuleLabel,
        soft_cap_min_per_hr: i64,
        now_utc: i64,
    ) -> Result<SiteRule, DbError> {
        let rule_key = normalize_rule_key(subject, rule_type);
        if rule_key.is_empty() {
            return Err(DbError::Validation("subject must not be empty".into()));
        }
        let rule = if let Some(protected) = crate::rulebook::protected_rule(&rule_key, now_utc) {
            protected
        } else {
            SiteRule {
                rule_key,
                rule_type,
                label,
                soft_cap_min_per_hr,
                locked: false,
                updated_utc: now_utc,
            }
        };
        self.upsert_site_rule(&rule)?;
        Ok(rule)
    }

    pub fn get_site_rule(&self, rule_key: &str) -> Result<Option<SiteRule>, DbError> {
        let key = normalize_domain(rule_key);
        Ok(self
            .conn
            .query_row(
                "SELECT rule_key, type, label, soft_cap_min_per_hr, locked, updated_utc
                 FROM site_rules WHERE rule_key = ?1",
                [key],
                row_to_rule,
            )
            .optional()?)
    }

    pub fn list_site_rules(&self) -> Result<Vec<SiteRule>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT rule_key, type, label, soft_cap_min_per_hr, locked, updated_utc
             FROM site_rules ORDER BY rule_key",
        )?;
        let rows = stmt.query_map([], row_to_rule)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    // ------------------------------------------------------------------
    // Course shelf
    // ------------------------------------------------------------------

    pub fn upsert_course_item(&self, item: &CourseItem) -> Result<(), DbError> {
        item.validate().map_err(DbError::Validation)?;
        self.conn.execute(
            "INSERT INTO course_shelf
                (playlist_or_video_id, title, url, playlist_items_json, last_position_sec,
                 verified_watch_min, completed, updated_utc)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(playlist_or_video_id) DO UPDATE SET
                title = excluded.title,
                url = excluded.url,
                playlist_items_json = excluded.playlist_items_json,
                last_position_sec = excluded.last_position_sec,
                verified_watch_min = excluded.verified_watch_min,
                completed = excluded.completed,
                updated_utc = excluded.updated_utc",
            params![
                item.playlist_or_video_id,
                item.title,
                item.url,
                item.playlist_items_json,
                item.last_position_sec,
                item.verified_watch_min,
                if item.completed { 1 } else { 0 },
                item.updated_utc,
            ],
        )?;
        Ok(())
    }

    pub fn list_course_shelf(&self) -> Result<Vec<CourseItem>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT playlist_or_video_id, title, url, playlist_items_json, last_position_sec,
                    verified_watch_min, completed, updated_utc
             FROM course_shelf ORDER BY updated_utc DESC, playlist_or_video_id",
        )?;
        let rows = stmt.query_map([], row_to_course)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    // ------------------------------------------------------------------
    // Daily summaries
    // ------------------------------------------------------------------

    pub fn upsert_daily_summary(&self, summary: &DailySummary) -> Result<(), DbError> {
        summary.validate().map_err(DbError::Validation)?;
        self.conn.execute(
            "INSERT INTO daily_summaries
                (study_date, gross_desk_min, away_breaks_min, phone_leakage_min, site_leakage_min,
                 sensor_offline_min, true_net_focus_min, focus_density_pct, longest_flow_min,
                 phone_glances, energy_tag, reconciled_utc)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(study_date) DO UPDATE SET
                gross_desk_min = excluded.gross_desk_min,
                away_breaks_min = excluded.away_breaks_min,
                phone_leakage_min = excluded.phone_leakage_min,
                site_leakage_min = excluded.site_leakage_min,
                sensor_offline_min = excluded.sensor_offline_min,
                true_net_focus_min = excluded.true_net_focus_min,
                focus_density_pct = excluded.focus_density_pct,
                longest_flow_min = excluded.longest_flow_min,
                phone_glances = excluded.phone_glances,
                energy_tag = excluded.energy_tag,
                reconciled_utc = excluded.reconciled_utc",
            params![
                summary.study_date,
                summary.gross_desk_min,
                summary.away_breaks_min,
                summary.phone_leakage_min,
                summary.site_leakage_min,
                summary.sensor_offline_min,
                summary.true_net_focus_min,
                summary.focus_density_pct,
                summary.longest_flow_min,
                summary.phone_glances,
                summary.energy_tag,
                summary.reconciled_utc,
            ],
        )?;
        Ok(())
    }

    pub fn get_daily_summary(&self, study_date: &str) -> Result<Option<DailySummary>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT study_date, gross_desk_min, away_breaks_min, phone_leakage_min,
                        site_leakage_min, sensor_offline_min, true_net_focus_min,
                        focus_density_pct, longest_flow_min, phone_glances, energy_tag,
                        reconciled_utc
                 FROM daily_summaries WHERE study_date = ?1",
                [study_date],
                row_to_summary,
            )
            .optional()?)
    }

    pub fn list_daily_summaries(&self) -> Result<Vec<DailySummary>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT study_date, gross_desk_min, away_breaks_min, phone_leakage_min,
                    site_leakage_min, sensor_offline_min, true_net_focus_min,
                    focus_density_pct, longest_flow_min, phone_glances, energy_tag,
                    reconciled_utc
             FROM daily_summaries ORDER BY study_date",
        )?;
        let rows = stmt.query_map([], row_to_summary)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    // ------------------------------------------------------------------
    // Amnesty
    // ------------------------------------------------------------------

    /// Record one amnesty. At most one is allowed per rolling 7 days.
    pub fn record_amnesty(&self, entry: &AmnestyEntry) -> Result<(), DbError> {
        if entry.amnesty_id.trim().is_empty() {
            return Err(DbError::Validation("amnesty_id must not be empty".into()));
        }
        if entry.adjusted_min_millis < 0 {
            return Err(DbError::Validation("adjusted_min must be >= 0".into()));
        }
        chrono::NaiveDate::parse_from_str(&entry.study_date, "%Y-%m-%d")
            .map_err(|_| DbError::Validation("study_date must be YYYY-MM-DD".into()))?;
        let window_start = entry.created_utc - 7 * 24 * 60 * 60 * 1000;
        let recent: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM amnesty_log WHERE created_utc > ?1 AND created_utc <= ?2",
            params![window_start, entry.created_utc],
            |row| row.get(0),
        )?;
        if recent > 0 {
            return Err(DbError::AmnestyCooldown);
        }
        self.conn.execute(
            "INSERT INTO amnesty_log (amnesty_id, study_date, adjusted_min, reason, created_utc)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                entry.amnesty_id,
                entry.study_date,
                entry.adjusted_min_millis as f64 / 60_000.0,
                entry.reason,
                entry.created_utc,
            ],
        )?;
        Ok(())
    }

    pub fn amnesty_adjusted_millis(&self, study_date: &str) -> Result<i64, DbError> {
        let total: f64 = self.conn.query_row(
            "SELECT COALESCE(SUM(adjusted_min), 0) FROM amnesty_log WHERE study_date = ?1",
            [study_date],
            |row| row.get(0),
        )?;
        Ok((total * 60_000.0).round() as i64)
    }

    pub fn list_amnesty(&self) -> Result<Vec<AmnestyEntry>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT amnesty_id, study_date, adjusted_min, reason, created_utc
             FROM amnesty_log ORDER BY created_utc DESC, amnesty_id",
        )?;
        let rows = stmt.query_map([], |row| {
            let minutes: f64 = row.get(2)?;
            Ok(AmnestyEntry {
                amnesty_id: row.get(0)?,
                study_date: row.get(1)?,
                adjusted_min_millis: (minutes * 60_000.0).round() as i64,
                reason: row.get(3)?,
                created_utc: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    // ------------------------------------------------------------------
    // Paired devices
    // ------------------------------------------------------------------

    pub fn upsert_paired_device(&self, device: &PairedDevice) -> Result<(), DbError> {
        if device.device_id.trim().is_empty() || device.token.trim().is_empty() {
            return Err(DbError::Validation(
                "paired device needs device_id and token".into(),
            ));
        }
        self.conn.execute(
            "INSERT INTO paired_devices
                (device_id, device_name, mdns_host, tailscale_ip, port, token, clock_offset_ms,
                 paired_utc, last_seen_utc)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(device_id) DO UPDATE SET
                device_name = excluded.device_name,
                mdns_host = excluded.mdns_host,
                tailscale_ip = excluded.tailscale_ip,
                port = excluded.port,
                token = excluded.token,
                clock_offset_ms = excluded.clock_offset_ms,
                paired_utc = excluded.paired_utc,
                last_seen_utc = excluded.last_seen_utc",
            params![
                device.device_id,
                device.device_name,
                device.mdns_host,
                device.tailscale_ip,
                device.port,
                device.token,
                device.clock_offset_ms,
                device.paired_utc,
                device.last_seen_utc,
            ],
        )?;
        Ok(())
    }

    pub fn list_paired_devices(&self) -> Result<Vec<PairedDevice>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT device_id, device_name, mdns_host, tailscale_ip, port, token, clock_offset_ms,
                    paired_utc, last_seen_utc
             FROM paired_devices ORDER BY paired_utc, device_id",
        )?;
        let rows = stmt.query_map([], row_to_paired_device)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn clock_offsets(&self) -> Result<std::collections::HashMap<String, i64>, DbError> {
        Ok(self
            .list_paired_devices()?
            .into_iter()
            .map(|device| (device.device_id, device.clock_offset_ms))
            .collect())
    }

    // ------------------------------------------------------------------
    // Settings
    // ------------------------------------------------------------------

    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO app_settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<String>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM app_settings WHERE key = ?1",
                [key],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn list_settings(&self) -> Result<std::collections::BTreeMap<String, String>, DbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, value FROM app_settings ORDER BY key")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let mut settings = std::collections::BTreeMap::new();
        for row in rows {
            let (key, value) = row?;
            settings.insert(key, value);
        }
        Ok(settings)
    }

    /// Logical day cutoff hour from settings (default 4, clamped to 0..=23).
    pub fn cutoff_hour(&self) -> Result<u32, DbError> {
        let parsed = self
            .get_setting("logical_day_cutoff_hour")?
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(4)
            .min(23);
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PhoneGlance;
    use tempfile::tempdir;

    #[test]
    fn wal_mode_migrations_and_protected_seed_rules() {
        let dir = tempdir().unwrap();
        let db = Db::open(dir.path().join("focus.db")).unwrap();
        assert_eq!(db.journal_mode().unwrap().to_lowercase(), "wal");
        assert_eq!(db.schema_version().unwrap(), crate::db::latest_version());
        assert!(db.foreign_keys_enabled().unwrap());
        db.check_integrity().unwrap();

        let rules = db.list_site_rules().unwrap();
        assert_eq!(rules.len(), 2);
        for rule in rules {
            assert_eq!(rule.label, RuleLabel::Distraction);
            assert!(rule.locked);
            assert_eq!(rule.rule_type, RuleType::Domain);
        }
        assert_eq!(db.cutoff_hour().unwrap(), 4);
        assert_eq!(
            db.get_setting("auto_backup_enabled").unwrap().as_deref(),
            Some("true")
        );
    }

    #[test]
    fn reopening_a_database_is_idempotent() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("focus.db");
        {
            let db = Db::open(&path).unwrap();
            db.set_setting("daytime_lock", "true").unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), 1);
        assert_eq!(
            db.get_setting("daytime_lock").unwrap().as_deref(),
            Some("true")
        );
    }

    #[test]
    fn newer_schema_is_rejected() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("future.db");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        drop(conn);
        match Db::open(&path) {
            Err(DbError::UnsupportedSchema { found: 99, .. }) => {}
            other => panic!("expected UnsupportedSchema, got {other:?}"),
        }
    }

    #[test]
    fn youtube_cannot_be_unlocked_by_classify_or_rule_upsert() {
        let db = Db::open_in_memory().unwrap();
        let rule = db
            .classify_subject(
                "https://www.YouTube.com/watch?v=x",
                RuleType::Domain,
                RuleLabel::Study,
                0,
                50,
            )
            .unwrap();
        assert_eq!(rule.rule_key, "youtube.com");
        assert_eq!(rule.label, RuleLabel::Distraction);
        assert!(rule.locked);

        let forged = SiteRule {
            rule_key: "youtu.be".into(),
            rule_type: RuleType::Domain,
            label: RuleLabel::Study,
            soft_cap_min_per_hr: 0,
            locked: false,
            updated_utc: 99,
        };
        let saved = db
            .upsert_site_rule(&forged)
            .map(|_| db.get_site_rule("youtu.be").unwrap().unwrap())
            .unwrap();
        assert_eq!(saved.label, RuleLabel::Distraction);
        assert!(saved.locked);
    }

    #[test]
    fn amnesty_allows_only_one_per_rolling_seven_days() {
        let db = Db::open_in_memory().unwrap();
        let day_ms = 24 * 60 * 60 * 1000;
        let first = AmnestyEntry {
            amnesty_id: "a1".into(),
            study_date: "2026-01-10".into(),
            adjusted_min_millis: 15 * 60_000,
            reason: "Sick pet".into(),
            created_utc: 1_000 * day_ms,
        };
        db.record_amnesty(&first).unwrap();
        let mut second = first.clone();
        second.amnesty_id = "a2".into();
        second.study_date = "2026-01-11".into();
        second.created_utc += 6 * day_ms;
        assert!(matches!(
            db.record_amnesty(&second),
            Err(DbError::AmnestyCooldown)
        ));

        second.created_utc = first.created_utc + 7 * day_ms + 1;
        db.record_amnesty(&second).unwrap();
    }

    #[test]
    fn phone_glances_round_trip() {
        let db = Db::open_in_memory().unwrap();
        db.add_phone_glance(&PhoneGlance {
            glance_id: "pixel:1000".into(),
            device_id: "pixel".into(),
            utc_ts: 1000,
        })
        .unwrap();
        db.add_phone_glance(&PhoneGlance {
            glance_id: "pixel:1000".into(),
            device_id: "pixel".into(),
            utc_ts: 1000,
        })
        .unwrap();
        assert_eq!(db.list_phone_glances().unwrap().len(), 1);
    }
}
