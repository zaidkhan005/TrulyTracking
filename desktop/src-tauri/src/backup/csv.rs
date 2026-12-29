//! Strict RFC 4180 CSV codec for the four canonical FocusLedger files.
//!
//! Properties enforced on every export:
//! - UTF-8 with BOM
//! - CRLF record separators
//! - RFC 4180 quoting via the `csv` crate
//! - ISO-8601 UTC timestamps
//! - formula-injection escaping for fields starting with `=`, `+`, `-`, `@`
//!
//! Parsing is symmetric and complete in memory before SQLite is touched.

use std::collections::BTreeMap;

use chrono::{DateTime, SecondsFormat, Utc};
use csv::{QuoteStyle, ReaderBuilder, StringRecord, Terminator, WriterBuilder};

use crate::backup::BackupError;
use crate::model::{Category, CourseItem, DailySummary, RawInterval, RuleType, SiteRule, Source};
use crate::rulebook::{normalize_rule_key, protected_rule};

pub const DAILY_FILE: &str = "focusledger_daily_receipts.csv";
pub const INTERVALS_FILE: &str = "focusledger_intervals.csv";
pub const RULES_FILE: &str = "focusledger_site_rules.csv";
pub const SHELF_FILE: &str = "focusledger_course_shelf.csv";

pub const CANONICAL_FILES: [&str; 4] = [DAILY_FILE, INTERVALS_FILE, RULES_FILE, SHELF_FILE];

pub const DAILY_HEADER: [&str; 9] = [
    "study_date",
    "gross_desk_min",
    "away_breaks_min",
    "phone_leakage_min",
    "true_net_focus_min",
    "focus_density_pct",
    "longest_flow_min",
    "phone_glances",
    "energy_tag",
];

pub const INTERVALS_HEADER: [&str; 8] = [
    "interval_id",
    "device_id",
    "start_utc",
    "end_utc",
    "category",
    "app_or_domain",
    "window_title",
    "source",
];

pub const RULES_HEADER: [&str; 5] = [
    "rule_key",
    "type",
    "label",
    "soft_cap_min_per_hr",
    "updated_utc",
];

pub const SHELF_HEADER: [&str; 7] = [
    "playlist_or_video_id",
    "title",
    "url",
    "last_position_sec",
    "verified_watch_min",
    "completed",
    "updated_utc",
];

const UTF8_BOM: &[u8; 3] = b"\xEF\xBB\xBF";

#[derive(Debug, Clone, PartialEq)]
pub enum ParsedTable {
    Daily(Vec<DailySummary>),
    Intervals(Vec<RawInterval>),
    Rules(Vec<SiteRule>),
    Shelf(Vec<CourseItem>),
}

// ----------------------------------------------------------------------
// Formula-injection escaping (reversible)
// ----------------------------------------------------------------------

/// Neutralize spreadsheet formula injection while keeping the CSV readable.
///
/// Fields starting with `=`, `+`, `-`, or `@` get a leading apostrophe.
/// A field that already starts with an apostrophe gets one extra apostrophe,
/// making the transform exactly reversible on import.
pub fn escape_formula_field(value: &str) -> String {
    match value.chars().next() {
        Some('=' | '+' | '-' | '@' | '\'') => format!("'{value}"),
        _ => value.to_string(),
    }
}

/// Reverse [`escape_formula_field`] exactly.
pub fn unescape_formula_field(value: &str) -> String {
    let mut chars = value.chars();
    if chars.next() == Some('\'') {
        let rest = chars.as_str();
        let mut rest_chars = rest.chars();
        match rest_chars.next() {
            Some('\'') => return rest.to_string(),
            Some('=' | '+' | '-' | '@') => return rest.to_string(),
            _ => {}
        }
    }
    value.to_string()
}

// ----------------------------------------------------------------------
// Scalar formatting / parsing
// ----------------------------------------------------------------------

pub fn format_timestamp(ms: i64) -> Result<String, String> {
    let dt = DateTime::<Utc>::from_timestamp_millis(ms)
        .ok_or_else(|| format!("timestamp {ms} is outside the supported range"))?;
    Ok(dt.to_rfc3339_opts(SecondsFormat::Millis, true))
}

pub fn parse_timestamp(value: &str) -> Result<i64, String> {
    let parsed = DateTime::parse_from_rfc3339(value)
        .map_err(|_| format!("'{value}' is not an ISO-8601 timestamp with a timezone"))?;
    if parsed.offset().local_minus_utc() != 0 {
        return Err(format!(
            "'{value}' is not UTC; expected a trailing 'Z' or +00:00 offset"
        ));
    }
    Ok(parsed.timestamp_millis())
}

fn format_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let mut text = format!("{value:.4}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" {
        "0".to_string()
    } else {
        text
    }
}

fn parse_number(value: &str) -> Result<f64, String> {
    let parsed: f64 = value
        .parse()
        .map_err(|_| format!("'{value}' is not a number"))?;
    if !parsed.is_finite() {
        return Err(format!("'{value}' is not finite"));
    }
    Ok(parsed)
}

fn parse_non_negative_int(value: &str) -> Result<i64, String> {
    let parsed: i64 = value
        .parse()
        .map_err(|_| format!("'{value}' is not an integer"))?;
    if parsed < 0 {
        return Err(format!("'{value}' must be >= 0"));
    }
    Ok(parsed)
}

// ----------------------------------------------------------------------
// Low-level table I/O
// ----------------------------------------------------------------------

fn write_table(header: &[&str], rows: &[Vec<String>]) -> Result<Vec<u8>, BackupError> {
    let mut writer = WriterBuilder::new()
        .terminator(Terminator::CRLF)
        .quote_style(QuoteStyle::Necessary)
        .from_writer(Vec::new());
    writer
        .write_record(header)
        .map_err(|error| BackupError::CsvSyntax {
            file: "export".into(),
            message: error.to_string(),
        })?;
    for row in rows {
        writer
            .write_record(row)
            .map_err(|error| BackupError::CsvSyntax {
                file: "export".into(),
                message: error.to_string(),
            })?;
    }
    let body = writer
        .into_inner()
        .map_err(|error| BackupError::CsvSyntax {
            file: "export".into(),
            message: error.into_error().to_string(),
        })?;
    let mut bytes = Vec::with_capacity(body.len() + 3);
    bytes.extend_from_slice(UTF8_BOM);
    bytes.extend_from_slice(&body);
    Ok(bytes)
}

/// Read and validate a header plus decoded string rows. Row numbers are 1-based
/// file lines where the header is row 1.
fn read_table(
    file: &str,
    bytes: &[u8],
    expected_header: &[&str],
) -> Result<Vec<(u64, Vec<String>)>, BackupError> {
    let body = bytes.strip_prefix(UTF8_BOM).unwrap_or(bytes);
    let text = std::str::from_utf8(body).map_err(|_| BackupError::InvalidUtf8(file.to_string()))?;
    let mut reader = ReaderBuilder::new()
        .has_headers(true)
        .flexible(false)
        .trim(csv::Trim::None)
        .from_reader(text.as_bytes());
    let headers = reader.headers().map_err(|error| match error.kind() {
        csv::ErrorKind::Io(io) if io.kind() == std::io::ErrorKind::UnexpectedEof => {
            BackupError::MissingHeader { file: file.into() }
        }
        _ => BackupError::CsvSyntax {
            file: file.into(),
            message: error.to_string(),
        },
    })?;
    if headers.is_empty() {
        return Err(BackupError::MissingHeader { file: file.into() });
    }
    let found: Vec<String> = headers.iter().map(unescape_formula_field).collect();
    let expected: Vec<String> = expected_header.iter().map(|h| h.to_string()).collect();
    if found != expected {
        return Err(BackupError::HeaderMismatch {
            file: file.into(),
            expected: expected.join(","),
            found: found.join(","),
        });
    }

    let mut rows = Vec::new();
    for (index, record) in reader.records().enumerate() {
        let line_number = (index as u64) + 2;
        let record: StringRecord = record.map_err(|error| BackupError::CsvSyntax {
            file: file.into(),
            message: format!("line {line_number}: {error}"),
        })?;
        let decoded: Vec<String> = record
            .iter()
            .map(unescape_formula_field)
            .collect::<Vec<_>>();
        rows.push((line_number, decoded));
    }
    Ok(rows)
}

fn collect_errors(file: &str, errors: Vec<(u64, String)>) -> Result<(), BackupError> {
    if errors.is_empty() {
        return Ok(());
    }
    let count = errors.len();
    let preview = errors
        .iter()
        .take(8)
        .map(|(row, message)| format!("{file}: row {row}: {message}"))
        .collect::<Vec<_>>()
        .join("; ");
    let suffix = if count > 8 {
        format!("; ... and {} more", count - 8)
    } else {
        String::new()
    };
    Err(BackupError::Validation(count, format!("{preview}{suffix}")))
}

// ----------------------------------------------------------------------
// Daily receipts
// ----------------------------------------------------------------------

pub fn encode_daily_receipts(rows: &[DailySummary]) -> Result<Vec<u8>, BackupError> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut record = Vec::with_capacity(DAILY_HEADER.len());
        record.push(escape_formula_field(&row.study_date));
        record.push(format_number(row.gross_desk_min));
        record.push(format_number(row.away_breaks_min));
        record.push(format_number(row.phone_leakage_min));
        record.push(format_number(row.true_net_focus_min));
        record.push(format_number(row.focus_density_pct));
        record.push(format_number(row.longest_flow_min));
        record.push(row.phone_glances.to_string());
        record.push(escape_formula_field(
            row.energy_tag.as_deref().unwrap_or(""),
        ));
        out.push(record);
    }
    write_table(&DAILY_HEADER, &out)
}

fn parse_daily_row(line: u64, fields: &[String]) -> Result<DailySummary, (u64, String)> {
    let err = |message: &str| (line, message.to_string());
    let date = &fields[0];
    if chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err() {
        return Err(err("study_date must be YYYY-MM-DD"));
    }
    let summary = DailySummary {
        study_date: date.clone(),
        gross_desk_min: parse_number(&fields[1])
            .map_err(|e| err(&format!("gross_desk_min: {e}")))?,
        away_breaks_min: parse_number(&fields[2])
            .map_err(|e| err(&format!("away_breaks_min: {e}")))?,
        phone_leakage_min: parse_number(&fields[3])
            .map_err(|e| err(&format!("phone_leakage_min: {e}")))?,
        site_leakage_min: 0.0,
        sensor_offline_min: 0.0,
        true_net_focus_min: parse_number(&fields[4])
            .map_err(|e| err(&format!("true_net_focus_min: {e}")))?,
        focus_density_pct: parse_number(&fields[5])
            .map_err(|e| err(&format!("focus_density_pct: {e}")))?,
        longest_flow_min: parse_number(&fields[6])
            .map_err(|e| err(&format!("longest_flow_min: {e}")))?,
        phone_glances: parse_non_negative_int(&fields[7])
            .map_err(|e| err(&format!("phone_glances: {e}")))?,
        energy_tag: if fields[8].is_empty() {
            None
        } else {
            Some(fields[8].clone())
        },
        reconciled_utc: 0,
    };
    summary.validate().map_err(|e| err(&e))?;
    Ok(summary)
}

// ----------------------------------------------------------------------
// Intervals
// ----------------------------------------------------------------------

pub fn encode_intervals(rows: &[RawInterval]) -> Result<Vec<u8>, BackupError> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let start = format_timestamp(row.start_utc).map_err(|message| BackupError::Row {
            file: INTERVALS_FILE.into(),
            row: 0,
            message,
        })?;
        let end = format_timestamp(row.end_utc).map_err(|message| BackupError::Row {
            file: INTERVALS_FILE.into(),
            row: 0,
            message,
        })?;
        out.push(vec![
            escape_formula_field(&row.interval_id),
            escape_formula_field(&row.device_id),
            start,
            end,
            row.category.as_str().to_string(),
            escape_formula_field(&row.app_or_domain),
            escape_formula_field(row.window_title.as_deref().unwrap_or("")),
            row.source.as_str().to_string(),
        ]);
    }
    write_table(&INTERVALS_HEADER, &out)
}

fn parse_interval_row(line: u64, fields: &[String]) -> Result<RawInterval, (u64, String)> {
    let err = |message: &str| (line, message.to_string());
    let category: Category = fields[4].parse().map_err(|e: String| err(&e))?;
    let source: Source = fields[7].parse().map_err(|e: String| err(&e))?;
    let start_utc = parse_timestamp(&fields[2]).map_err(|e| err(&format!("start_utc: {e}")))?;
    let end_utc = parse_timestamp(&fields[3]).map_err(|e| err(&format!("end_utc: {e}")))?;
    let interval = RawInterval {
        interval_id: fields[0].clone(),
        device_id: fields[1].clone(),
        start_utc,
        end_utc,
        category,
        app_or_domain: fields[5].clone(),
        window_title: if fields[6].is_empty() {
            None
        } else {
            Some(fields[6].clone())
        },
        source,
    };
    interval.validate().map_err(|e| err(&e))?;
    Ok(interval)
}

// ----------------------------------------------------------------------
// Site rules
// ----------------------------------------------------------------------

pub fn encode_site_rules(rows: &[SiteRule]) -> Result<Vec<u8>, BackupError> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let updated = format_timestamp(row.updated_utc).map_err(|message| BackupError::Row {
            file: RULES_FILE.into(),
            row: 0,
            message,
        })?;
        out.push(vec![
            escape_formula_field(&row.rule_key),
            row.rule_type.as_str().to_string(),
            row.label.as_str().to_string(),
            row.soft_cap_min_per_hr.to_string(),
            updated,
        ]);
    }
    write_table(&RULES_HEADER, &out)
}

fn parse_rule_row(line: u64, fields: &[String]) -> Result<SiteRule, (u64, String)> {
    let err = |message: &str| (line, message.to_string());
    let rule_type: RuleType = fields[1].parse().map_err(|e: String| err(&e))?;
    let label = fields[2].parse().map_err(|e: String| err(&e))?;
    let rule_key = normalize_rule_key(&fields[0], rule_type);
    if rule_key.is_empty() {
        return Err(err("rule_key must not be empty"));
    }
    let soft_cap_min_per_hr = parse_non_negative_int(&fields[3])
        .map_err(|e| err(&format!("soft_cap_min_per_hr: {e}")))?;
    let updated_utc = parse_timestamp(&fields[4]).map_err(|e| err(&format!("updated_utc: {e}")))?;
    let rule = if let Some(protected) = protected_rule(&rule_key, updated_utc) {
        // A forged CSV cannot unlock or reclassify YouTube.
        protected
    } else {
        SiteRule {
            rule_key,
            rule_type,
            label,
            soft_cap_min_per_hr,
            locked: false,
            updated_utc,
        }
    };
    rule.validate().map_err(|e| err(&e))?;
    Ok(rule)
}

// ----------------------------------------------------------------------
// Course shelf
// ----------------------------------------------------------------------

pub fn encode_course_shelf(rows: &[CourseItem]) -> Result<Vec<u8>, BackupError> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let updated = format_timestamp(row.updated_utc).map_err(|message| BackupError::Row {
            file: SHELF_FILE.into(),
            row: 0,
            message,
        })?;
        out.push(vec![
            escape_formula_field(&row.playlist_or_video_id),
            escape_formula_field(&row.title),
            escape_formula_field(&row.url),
            row.last_position_sec.to_string(),
            format_number(row.verified_watch_min),
            if row.completed {
                "1".into()
            } else {
                "0".into()
            },
            updated,
        ]);
    }
    write_table(&SHELF_HEADER, &out)
}

fn parse_shelf_row(line: u64, fields: &[String]) -> Result<CourseItem, (u64, String)> {
    let err = |message: &str| (line, message.to_string());
    let completed = match fields[5].as_str() {
        "0" => false,
        "1" => true,
        other => return Err(err(&format!("completed must be 0 or 1, got '{other}'"))),
    };
    let item = CourseItem {
        playlist_or_video_id: fields[0].clone(),
        title: fields[1].clone(),
        url: fields[2].clone(),
        playlist_items_json: None,
        last_position_sec: parse_non_negative_int(&fields[3])
            .map_err(|e| err(&format!("last_position_sec: {e}")))?,
        verified_watch_min: parse_number(&fields[4])
            .map_err(|e| err(&format!("verified_watch_min: {e}")))?,
        completed,
        updated_utc: parse_timestamp(&fields[6]).map_err(|e| err(&format!("updated_utc: {e}")))?,
    };
    item.validate().map_err(|e| err(&e))?;
    Ok(item)
}

// ----------------------------------------------------------------------
// Public dispatch
// ----------------------------------------------------------------------

/// Parse one canonical CSV file. The filename must be exact.
pub fn parse_csv(file: &str, bytes: &[u8]) -> Result<ParsedTable, BackupError> {
    match file {
        DAILY_FILE => {
            let rows = read_table(file, bytes, &DAILY_HEADER)?;
            let mut values = Vec::with_capacity(rows.len());
            let mut errors = Vec::new();
            for (line, fields) in rows {
                match parse_daily_row(line, &fields) {
                    Ok(value) => values.push(value),
                    Err(error) => errors.push(error),
                }
            }
            collect_errors(file, errors)?;
            Ok(ParsedTable::Daily(values))
        }
        INTERVALS_FILE => {
            let rows = read_table(file, bytes, &INTERVALS_HEADER)?;
            let mut values = Vec::with_capacity(rows.len());
            let mut errors = Vec::new();
            for (line, fields) in rows {
                match parse_interval_row(line, &fields) {
                    Ok(value) => values.push(value),
                    Err(error) => errors.push(error),
                }
            }
            collect_errors(file, errors)?;
            Ok(ParsedTable::Intervals(values))
        }
        RULES_FILE => {
            let rows = read_table(file, bytes, &RULES_HEADER)?;
            let mut values = Vec::with_capacity(rows.len());
            let mut errors = Vec::new();
            for (line, fields) in rows {
                match parse_rule_row(line, &fields) {
                    Ok(value) => values.push(value),
                    Err(error) => errors.push(error),
                }
            }
            collect_errors(file, errors)?;
            Ok(ParsedTable::Rules(values))
        }
        SHELF_FILE => {
            let rows = read_table(file, bytes, &SHELF_HEADER)?;
            let mut values = Vec::with_capacity(rows.len());
            let mut errors = Vec::new();
            for (line, fields) in rows {
                match parse_shelf_row(line, &fields) {
                    Ok(value) => values.push(value),
                    Err(error) => errors.push(error),
                }
            }
            collect_errors(file, errors)?;
            Ok(ParsedTable::Shelf(values))
        }
        other => Err(BackupError::UnknownFile(other.to_string())),
    }
}

/// Parse a set of canonical CSV byte buffers.
pub fn parse_files(files: &BTreeMap<String, Vec<u8>>) -> Result<super::BackupBundle, BackupError> {
    super::parse_bundle(files)
}

/// Header specification loaded from the shared schema, checked by tests.
pub fn shared_header_spec() -> serde_json::Value {
    serde_json::from_str(include_str!("../../../../shared/schemas/csv_headers.json"))
        .expect("shared CSV schema is valid JSON")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_headers_match_shared_schema_file() {
        let spec = shared_header_spec();
        let files = spec["files"].as_object().unwrap();
        let expected = |name: &str| -> Vec<String> {
            files[name]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(expected(DAILY_FILE), DAILY_HEADER);
        assert_eq!(expected(INTERVALS_FILE), INTERVALS_HEADER);
        assert_eq!(expected(RULES_FILE), RULES_HEADER);
        assert_eq!(expected(SHELF_FILE), SHELF_HEADER);
        assert_eq!(files.len(), 4);
        assert_eq!(CANONICAL_FILES.len(), 4);
    }

    #[test]
    fn formula_escaping_is_reversible_for_every_dangerous_prefix() {
        let cases = [
            "=SUM(A1:A2)",
            "+1+1",
            "-2+3",
            "@SUM(1,2)",
            "'already apostrophe",
            "''two apostrophes",
            "'=looks escaped",
            "normal text",
            "",
            "Étude — ünïcode",
        ];
        for original in cases {
            let escaped = escape_formula_field(original);
            assert_eq!(
                unescape_formula_field(&escaped),
                original,
                "case {original:?}"
            );
            if matches!(original.chars().next(), Some('=' | '+' | '-' | '@')) {
                assert!(escaped.starts_with('\''));
                assert_eq!(unescape_formula_field(&escaped), original);
            }
        }
        assert_eq!(escape_formula_field("=1+1"), "'=1+1");
        assert_eq!(escape_formula_field("'=1+1"), "''=1+1");
        assert_eq!(unescape_formula_field("'=1+1"), "=1+1");
        assert_eq!(unescape_formula_field("''=1+1"), "'=1+1");
    }

    #[test]
    fn rfc4180_quotes_commas_quotes_and_newlines_and_round_trips() {
        let interval = RawInterval::new(
            "desk-1",
            1_767_225_600_000,
            1_767_225_660_000,
            Category::Study,
            "docs.google.com",
            Some("Title, with \"quotes\"\nand a newline".into()),
            Source::LiveDesktop,
        );
        let bytes = encode_intervals(std::slice::from_ref(&interval)).unwrap();
        let body = std::str::from_utf8(&bytes[3..]).unwrap();
        assert!(body.starts_with("interval_id,device_id,start_utc,end_utc,category,app_or_domain,window_title,source\r\n"));
        assert!(body.contains("\"Title, with \"\"quotes\"\"\nand a newline\""));
        let parsed = parse_csv(INTERVALS_FILE, &bytes).unwrap();
        let ParsedTable::Intervals(rows) = parsed else {
            panic!("wrong table")
        };
        assert_eq!(rows, vec![interval]);
    }

    #[test]
    fn rejects_missing_bom_is_fine_but_bad_headers_and_columns_fail() {
        let bytes = b"wrong,header\r\n1,2\r\n";
        match parse_csv(DAILY_FILE, bytes) {
            Err(BackupError::HeaderMismatch { .. }) => {}
            other => panic!("expected header mismatch, got {other:?}"),
        }
        // A file without a BOM is accepted for robustness on import.
        let no_bom = format!("{}\r\n", DAILY_HEADER.join(","));
        let ParsedTable::Daily(rows) = parse_csv(DAILY_FILE, no_bom.as_bytes()).unwrap() else {
            panic!("wrong table")
        };
        assert!(rows.is_empty());
        // A valid header with a short row fails.
        let short = format!("{}\r\n2026-01-01,60\r\n", DAILY_HEADER.join(","));
        assert!(parse_csv(DAILY_FILE, short.as_bytes()).is_err());
    }

    #[test]
    fn rejects_non_utc_and_malformed_timestamps() {
        assert!(parse_timestamp("2026-01-01T04:00:00.000Z").is_ok());
        assert_eq!(
            parse_timestamp("2026-01-01T04:00:00.000Z").unwrap(),
            1_767_240_000_000
        );
        assert!(parse_timestamp("2026-01-01T06:00:00+02:00").is_err());
        assert!(parse_timestamp("2026-01-01 04:00:00").is_err());
        assert!(parse_timestamp("1767225600000").is_err());
    }

    #[test]
    fn rejects_bad_types_categories_sources_and_non_deterministic_ids() {
        // Bad category.
        let interval = RawInterval::new(
            "desk",
            1_000,
            2_000,
            Category::Study,
            "a.com",
            None,
            Source::LiveDesktop,
        );
        let good = encode_intervals(std::slice::from_ref(&interval)).unwrap();
        let text = std::str::from_utf8(&good[3..])
            .unwrap()
            .replace(",study,", ",nap,");
        assert!(parse_csv(INTERVALS_FILE, text.as_bytes()).is_err());

        // Non-deterministic ID.
        let text = std::str::from_utf8(&good[3..])
            .unwrap()
            .replace(&interval.interval_id, "made-up-id");
        assert!(parse_csv(INTERVALS_FILE, text.as_bytes()).is_err());

        // End before start.
        let bad = std::str::from_utf8(&good[3..])
            .unwrap()
            .replace("1970-01-01T00:00:02.000Z", "1970-01-01T00:00:00.500Z");
        assert!(parse_csv(INTERVALS_FILE, bad.as_bytes()).is_err());
    }

    #[test]
    fn rejects_bad_daily_energy_tag_and_negative_numbers() {
        let header = DAILY_HEADER.join(",");
        let bad_tag = format!("{header}\r\n2026-01-01,60,0,0,50,83.33,20,0,\"Partied\"\r\n");
        assert!(parse_csv(DAILY_FILE, bad_tag.as_bytes()).is_err());
        let negative = format!("{header}\r\n2026-01-01,-60,0,0,50,83.33,20,0,\r\n");
        assert!(parse_csv(DAILY_FILE, negative.as_bytes()).is_err());
        let good = format!("{header}\r\n2026-01-01,60,5,10,45,75,20,3,Steady\r\n");
        let ParsedTable::Daily(rows) = parse_csv(DAILY_FILE, good.as_bytes()).unwrap() else {
            panic!("wrong table")
        };
        assert_eq!(rows[0].true_net_focus_min, 45.0);
        assert_eq!(rows[0].energy_tag.as_deref(), Some("Steady"));
        assert_eq!(rows[0].site_leakage_min, 0.0);
    }

    #[test]
    fn forged_youtube_rule_is_forced_back_to_locked_distraction() {
        let header = RULES_HEADER.join(",");
        let forged =
            format!("{header}\r\n\"youtube.com\",domain,Study,0,2026-01-01T00:00:00.000Z\r\n");
        let ParsedTable::Rules(rules) = parse_csv(RULES_FILE, forged.as_bytes()).unwrap() else {
            panic!("wrong table")
        };
        assert_eq!(rules[0].label, crate::model::RuleLabel::Distraction);
        assert!(rules[0].locked);
    }

    #[test]
    fn numeric_formatting_is_stable_and_compact() {
        assert_eq!(format_number(60.0), "60");
        assert_eq!(format_number(83.33), "83.33");
        assert_eq!(format_number(0.0), "0");
        assert_eq!(format_number(-0.0), "0");
        assert_eq!(format_number(12.345), "12.345");
        assert_eq!(format_number(1.0 / 3.0), "0.3333");
    }
}
