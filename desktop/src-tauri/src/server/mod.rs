//! Local Axum HTTP + WebSocket server on `127.0.0.1:4321` with LAN/Tailscale
//! peer endpoints. The same routes back the React UI, the Clean Player, phone
//! sync, and the native overlay windows.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use chrono::NaiveDate;
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, Mutex};
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};

use crate::backup::{
    export_bundle, import_bundle, import_csv_files, parse_bundle, ImportMode, ImportOptions,
};
use crate::db::{Db, DbError};
use crate::drive::{self, DriveConfig, DriveError, Pkce, TokenStore};
use crate::model::{
    CourseItem, DailySummary, PairedDevice, PhoneGlance, RawInterval, RuleLabel, RuleType, Source,
    ENERGY_TAGS,
};
use crate::onboarding::{auto_scan_local, restore_from_path};
use crate::permissions::{self, PermissionId, PermissionReport};
use crate::reconciler::{local_offset_seconds, reconcile_and_store, study_date_for_utc};
use crate::sensors::{self, youtube_media_ref, Browser, MediaRef};

type HmacSha256 = Hmac<Sha256>;

pub const DEFAULT_PORT: u16 = 4321;
const AUTH_SKEW_MS: i64 = 5 * 60 * 1000;
const PAIRING_TTL_MS: i64 = 10 * 60 * 1000;

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }
    fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            message: message.into(),
        }
    }
    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
        }
    }
    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: message.into(),
        }
    }
    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: message.into(),
        }
    }
    fn unavailable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

impl From<DbError> for ApiError {
    fn from(error: DbError) -> Self {
        ApiError::internal(error.to_string())
    }
}

impl From<crate::backup::BackupError> for ApiError {
    fn from(error: crate::backup::BackupError) -> Self {
        ApiError::bad_request(error.to_string())
    }
}

impl From<crate::onboarding::OnboardingError> for ApiError {
    fn from(error: crate::onboarding::OnboardingError) -> Self {
        ApiError::bad_request(error.to_string())
    }
}

impl From<crate::reconciler::ReconcileError> for ApiError {
    fn from(error: crate::reconciler::ReconcileError) -> Self {
        ApiError::internal(error.to_string())
    }
}

impl From<DriveError> for ApiError {
    fn from(error: DriveError) -> Self {
        match error {
            DriveError::NotConfigured => ApiError::unavailable(error.to_string()),
            DriveError::Api {
                status: 401,
                message,
            } => ApiError::unauthorized(format!("Google Drive authorization expired: {message}")),
            DriveError::OAuth(message) => ApiError::bad_request(format!("Google Drive: {message}")),
            other => ApiError::internal(other.to_string()),
        }
    }
}

struct PendingDriveAuth {
    state: String,
    pkce: Pkce,
    created_utc_ms: i64,
}

const DRIVE_AUTH_TTL_MS: i64 = 10 * 60 * 1000;

struct Inner {
    db_path: PathBuf,
    client: reqwest::Client,
    drive_http: reqwest::Client,
    listen_port: AtomicU16,
    active_study: AtomicBool,
    player_tx: broadcast::Sender<String>,
    pairing: Mutex<Option<PairingOffer>>,
    drive_auth: Mutex<Option<PendingDriveAuth>>,
    discovery: std::sync::Mutex<Option<crate::discovery::Advertiser>>,
    session_token: String,
    started_utc_ms: i64,
}

/// Setting key that holds the desktop's stable identity, shared by pairing QR
/// codes and the mDNS TXT record so phones can rediscover the desktop.
const DESKTOP_DEVICE_ID_KEY: &str = "desktop_device_id";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingOffer {
    pub device_id: String,
    pub device_name: String,
    pub mdns_host: Option<String>,
    pub tailscale_ip: Option<String>,
    pub port: u16,
    pub token: String,
    pub expires_utc_ms: i64,
}

/// Shared application state. Cheap to clone; opens short-lived SQLite handles.
#[derive(Clone)]
pub struct AppState {
    inner: Arc<Inner>,
}

impl AppState {
    pub fn new(db_path: impl Into<PathBuf>) -> Result<Self, DbError> {
        let db_path = db_path.into();
        Db::open(&db_path)?;
        let (player_tx, _) = broadcast::channel(64);
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .user_agent("FocusLedger/0.1 (local study player)")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let drive_http = drive::http_client().unwrap_or_else(|_| reqwest::Client::new());
        Ok(Self {
            inner: Arc::new(Inner {
                db_path,
                client,
                drive_http,
                listen_port: AtomicU16::new(DEFAULT_PORT),
                active_study: AtomicBool::new(false),
                player_tx,
                pairing: Mutex::new(None),
                drive_auth: Mutex::new(None),
                discovery: std::sync::Mutex::new(None),
                session_token: random_hex(32),
                started_utc_ms: now_ms(),
            }),
        })
    }

    /// Record the port the local server actually bound. The Google Drive
    /// OAuth loopback redirect must use this exact port.
    pub fn set_listen_port(&self, port: u16) {
        self.inner.listen_port.store(port, Ordering::SeqCst);
    }

    pub fn listen_port(&self) -> u16 {
        self.inner.listen_port.load(Ordering::SeqCst)
    }

    /// Stable desktop identity. Generated once per database and reused by
    /// every pairing QR code and by the mDNS advertisement.
    pub fn local_device_id(&self) -> Result<String, DbError> {
        let db = self.db()?;
        if let Some(existing) = db.get_setting(DESKTOP_DEVICE_ID_KEY)? {
            let trimmed = existing.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
        }
        let id = format!("desktop-{}", random_hex(6));
        db.set_setting(DESKTOP_DEVICE_ID_KEY, &id)?;
        Ok(id)
    }

    /// Advertise this server on the local network over mDNS so the paired
    /// phone can find it after the desktop's IP address changes. Best effort:
    /// sync over Tailscale and the QR host names still work without mDNS.
    pub fn start_discovery(&self, port: u16) -> bool {
        if self
            .inner
            .discovery
            .lock()
            .map(|guard| guard.is_some())
            .unwrap_or(false)
        {
            return true;
        }
        let Ok(device_id) = self.local_device_id() else {
            return false;
        };
        let name = local_hostname()
            .map(|host| host.trim_end_matches(".local").to_string())
            .unwrap_or_else(|| "FocusLedger Desktop".to_string());
        match crate::discovery::Advertiser::start(
            port,
            &device_id,
            &name,
            env!("CARGO_PKG_VERSION"),
        ) {
            Ok(advertiser) => {
                if let Ok(mut guard) = self.inner.discovery.lock() {
                    *guard = Some(advertiser);
                }
                true
            }
            Err(error) => {
                eprintln!("FocusLedger mDNS advertisement unavailable: {error}");
                false
            }
        }
    }

    /// Full DNS-SD name of this desktop's advertisement, when active.
    pub fn mdns_fullname(&self) -> Option<String> {
        self.inner
            .discovery
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|adv| adv.fullname().to_string()))
    }

    /// Google Drive configuration, or `None` when no client id is set.
    pub fn drive_config(&self) -> Option<DriveConfig> {
        DriveConfig::from_env(self.listen_port())
    }

    /// Private token file beside the database (never in a synced folder).
    pub fn drive_token_store(&self) -> TokenStore {
        let dir = self
            .inner
            .db_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."));
        TokenStore::new(dir.join("drive-token.json"))
    }

    pub fn db_path(&self) -> &PathBuf {
        &self.inner.db_path
    }

    pub fn db(&self) -> Result<Db, DbError> {
        Db::open(&self.inner.db_path)
    }

    pub fn session_token(&self) -> &str {
        &self.inner.session_token
    }

    pub fn set_study_active(&self, active: bool) {
        self.inner.active_study.store(active, Ordering::SeqCst);
    }

    pub fn study_active_hint(&self) -> bool {
        self.inner.active_study.load(Ordering::SeqCst)
    }

    pub fn subscribe_player(&self) -> broadcast::Receiver<String> {
        self.inner.player_tx.subscribe()
    }

    pub fn send_player_command(&self, command: Value) {
        let _ = self.inner.player_tx.send(command.to_string());
    }

    /// Push `{"cmd":"pause"}` to every connected Clean Player.
    pub fn pause_players(&self, reason: &str) {
        self.send_player_command(json!({"cmd": "pause", "reason": reason}));
    }

    /// Push `{"cmd":"resume"}` to every connected Clean Player.
    pub fn resume_players(&self) {
        self.send_player_command(json!({"cmd": "resume"}));
    }
}

fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    OsRng.fill_bytes(&mut buffer);
    hex::encode(buffer)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn hmac_hex(token: &str, message: &str) -> String {
    let mut mac =
        HmacSha256::new_from_slice(token.as_bytes()).expect("HMAC accepts any key length");
    mac.update(message.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

fn local_hostname() -> Option<String> {
    let raw = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())?;
    let name = raw.trim().trim_end_matches(".local");
    if name.is_empty() {
        None
    } else {
        Some(format!("{name}.local"))
    }
}

fn tailscale_ip() -> Option<String> {
    let output = std::process::Command::new("tailscale")
        .args(["ip", "-4"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    text.lines()
        .next()
        .filter(|line| line.parse::<std::net::Ipv4Addr>().is_ok())
        .map(str::to_string)
}

fn parse_permission_id(value: &str) -> Option<PermissionId> {
    serde_json::from_value::<PermissionId>(Value::String(value.to_string())).ok()
}

// ----------------------------------------------------------------------
// Router and server startup
// ----------------------------------------------------------------------

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/api/v1/health", get(health))
        .route("/api/v1/bootstrap", get(bootstrap))
        .route("/api/v1/permissions", get(get_permissions))
        .route("/api/v1/permissions/request", post(request_permission))
        .route("/api/v1/permissions/relaunch", post(relaunch_app))
        .route("/api/v1/onboarding/auto-scan", post(onboarding_auto_scan))
        .route("/api/v1/onboarding/restore", post(onboarding_restore))
        .route("/api/v1/dashboard", get(dashboard))
        .route("/api/v1/rules", get(list_rules).post(classify_rule))
        .route("/api/v1/courses", get(list_courses).post(upsert_course))
        .route("/api/v1/courses/{id}/resume", post(resume_course))
        .route("/api/v1/day/energy", post(set_energy_tag))
        .route("/api/v1/day/amnesty", post(record_amnesty_http))
        .route("/api/v1/settings", get(get_settings).post(set_settings))
        .route("/api/v1/backup/emergency", get(emergency_backup))
        .route("/api/v1/backup/import", post(import_backup_http))
        .route("/api/v1/backup/local-now", post(backup_local_now))
        .route("/api/v1/drive/status", get(drive_status))
        .route("/api/v1/drive/connect", post(drive_connect))
        .route("/api/v1/drive/callback", get(drive_callback))
        .route("/api/v1/drive/backup", post(drive_backup))
        .route("/api/v1/drive/restore", post(drive_restore))
        .route("/api/v1/drive/disconnect", post(drive_disconnect))
        .route("/api/v1/player/rescue", post(player_rescue))
        .route("/api/v1/player/local-stream", get(player_local_stream))
        .route("/api/v1/player/position", post(player_position))
        .route("/api/v1/player/auto-pause", post(player_auto_pause))
        .route("/ws/player", get(player_ws))
        .route("/api/v1/discover", get(discover_services))
        .route("/api/v1/pair/new", post(pair_new))
        .route("/api/v1/pair/confirm", post(pair_confirm))
        .route("/api/v1/phone/ping", post(phone_ping))
        .route("/api/v1/sync/batch", post(sync_batch))
        .route("/api/v1/sync/export", get(sync_export))
        .route("/api/v1/sync/import", post(sync_import));

    let router = api
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any),
        )
        .with_state(state);

    if let Some(dist) = dist_dir() {
        let index = dist.join("index.html");
        router.fallback_service(ServeDir::new(dist).not_found_service(ServeFile::new(index)))
    } else {
        router.fallback(fallback_dev)
    }
}

fn dist_dir() -> Option<PathBuf> {
    let candidates = [
        std::env::var_os("FOCUSLEDGER_DIST").map(PathBuf::from),
        Some(PathBuf::from("desktop/dist")),
        Some(PathBuf::from("../dist")),
        Some(PathBuf::from("dist")),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|path| path.join("index.html").is_file())
}

async fn fallback_dev() -> impl IntoResponse {
    (
        StatusCode::OK,
        axum::response::Html(
            "<!doctype html><meta charset=\"utf-8\"><title>FocusLedger API</title>\
             <body style=\"font-family:system-ui;background:#0B0D10;color:#e5e7eb;padding:40px\">\
             <h1>FocusLedger local server is running</h1>\
             <p>The UI bundle is not built yet. Run <code>npm run build</code> in <code>desktop/</code>, \
             or open the Vite dev server for the UI.</p>\
             <p><a style=\"color:#10B981\" href=\"/api/v1/health\">/api/v1/health</a></p></body>",
        ),
    )
}

/// Bind and serve. Returns the local address (useful when binding port 0 in tests).
pub async fn serve(state: AppState, addr: SocketAddr) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr).await?;
    let local = listener.local_addr()?;
    state.set_listen_port(local.port());
    state.start_discovery(local.port());
    eprintln!("FocusLedger local server listening on http://{local}");
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
}

/// Bind on an ephemeral or requested port and return a join handle.
pub async fn spawn_server(
    state: AppState,
    addr: SocketAddr,
) -> std::io::Result<(SocketAddr, tokio::task::JoinHandle<std::io::Result<()>>)> {
    let listener = TcpListener::bind(addr).await?;
    let local = listener.local_addr()?;
    state.set_listen_port(local.port());
    let handle = tokio::spawn(async move { axum::serve(listener, router(state)).await });
    Ok((local, handle))
}

// ----------------------------------------------------------------------
// Core handlers
// ----------------------------------------------------------------------

async fn health(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({
        "status": "ok",
        "service": "focusledger",
        "protocol": 1,
        "version": crate::VERSION,
        "started_utc_ms": state.inner.started_utc_ms,
        "server_utc_ms": now_ms(),
    })))
}

async fn bootstrap(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let db = state.db()?;
    let today = local_study_date(now_ms(), db.cutoff_hour()?);
    Ok(Json(json!({
        "version": crate::VERSION,
        "permissions": permissions::check_permissions(),
        "today": today.format("%Y-%m-%d").to_string(),
        "cutoff_hour": db.cutoff_hour()?,
        "study_active": is_study_active(&state, &db)?,
        "server_utc_ms": now_ms(),
        "session_token": state.session_token(),
        "backup_root": crate::onboarding::default_backup_root().display().to_string(),
    })))
}

fn local_study_date(utc_ms: i64, cutoff_hour: u32) -> NaiveDate {
    let guess = chrono::DateTime::from_timestamp_millis(utc_ms)
        .map(|dt| dt.date_naive())
        .unwrap_or_else(|| {
            chrono::DateTime::from_timestamp(0, 0)
                .expect("epoch")
                .date_naive()
        });
    let offset = local_offset_seconds(guess, cutoff_hour);
    study_date_for_utc(utc_ms, cutoff_hour, offset)
}

fn is_study_active(state: &AppState, db: &Db) -> Result<bool, ApiError> {
    if state.study_active_hint() {
        return Ok(true);
    }
    let now = now_ms();
    let active = db.list_raw_intervals()?.into_iter().any(|interval| {
        interval.start_utc <= now
            && interval.end_utc > now
            && interval.source.anchors_desk()
            && matches!(
                interval.category,
                crate::model::Category::Study | crate::model::Category::DeskPaper
            )
    });
    Ok(active)
}

async fn get_permissions() -> Json<PermissionReport> {
    Json(permissions::check_permissions())
}

#[derive(Deserialize)]
struct PermissionRequest {
    id: String,
}

async fn request_permission(
    Json(payload): Json<PermissionRequest>,
) -> Result<Json<PermissionReport>, ApiError> {
    let id = parse_permission_id(&payload.id)
        .ok_or_else(|| ApiError::bad_request(format!("unknown permission '{}'", payload.id)))?;
    permissions::request_permission(id)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(Json(permissions::check_permissions()))
}

async fn relaunch_app() -> Result<Json<Value>, ApiError> {
    permissions::relaunch().map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(Json(json!({"status": "relaunching"})))
}

async fn onboarding_auto_scan() -> Json<Value> {
    let result = auto_scan_local();
    // Remote scan flags are filled by the UI's peer and Drive steps.
    Json(json!({
        "privacy_pledge": result.privacy_pledge,
        "scanned_roots": result.scanned_roots,
        "duration_ms": result.duration_ms,
        "candidates": result.candidates,
        "needs_remote_scan": result.needs_remote_scan,
    }))
}

#[derive(Deserialize)]
struct RestoreRequest {
    path: String,
}

async fn onboarding_restore(
    State(state): State<AppState>,
    Json(payload): Json<RestoreRequest>,
) -> Result<Json<Value>, ApiError> {
    let db = state.db()?;
    let report = restore_from_path(&db, std::path::Path::new(&payload.path), now_ms())?;
    Ok(Json(json!({
        "status": "ok",
        "files_imported": report.files_imported,
        "intervals_inserted": report.intervals_inserted,
        "recomputed_dates": report.recomputed_dates,
        "summaries_written": report.summaries_written,
    })))
}

async fn dashboard(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let db = state.db()?;
    let cutoff = db.cutoff_hour()?;
    let now = now_ms();
    let today = local_study_date(now, cutoff).format("%Y-%m-%d").to_string();
    let settings = db.list_settings()?;
    let amnesty = db.list_amnesty()?;
    let amnesty_recent = amnesty
        .iter()
        .any(|entry| entry.created_utc > now - 7 * 24 * 60 * 60 * 1000);
    Ok(Json(json!({
        "generated_utc_ms": now,
        "today": today,
        "cutoff_hour": cutoff,
        "study_active": is_study_active(&state, &db)?,
        "summaries": db.list_daily_summaries()?,
        "intervals": db.list_raw_intervals()?,
        "rules": db.list_site_rules()?,
        "courses": db.list_course_shelf()?,
        "settings": settings,
        "amnesty_recent": amnesty_recent,
    })))
}

async fn list_rules(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({"rules": state.db()?.list_site_rules()?})))
}

#[derive(Deserialize)]
struct ClassifyRequest {
    subject: String,
    #[serde(rename = "type")]
    rule_type: String,
    label: String,
    #[serde(default)]
    soft_cap_min_per_hr: i64,
}

async fn classify_rule(
    State(state): State<AppState>,
    Json(payload): Json<ClassifyRequest>,
) -> Result<Json<Value>, ApiError> {
    let rule_type: RuleType = payload
        .rule_type
        .parse()
        .map_err(|e: String| ApiError::bad_request(e))?;
    let label: RuleLabel = payload
        .label
        .parse()
        .map_err(|e: String| ApiError::bad_request(e))?;
    let db = state.db()?;
    let rule = db.classify_subject(
        &payload.subject,
        rule_type,
        label,
        payload.soft_cap_min_per_hr,
        now_ms(),
    )?;
    // Re-reconcile affected days so the classification takes effect immediately.
    let dates: std::collections::BTreeSet<NaiveDate> = db
        .list_raw_intervals()?
        .into_iter()
        .map(|interval| local_study_date(interval.start_utc, db.cutoff_hour().unwrap_or(4)))
        .collect();
    for date in dates {
        let cutoff = db.cutoff_hour()?;
        reconcile_and_store(&db, date, cutoff, local_offset_seconds(date, cutoff))?;
    }
    Ok(Json(json!({"rule": rule, "rules": db.list_site_rules()?})))
}

async fn list_courses(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({"courses": state.db()?.list_course_shelf()?})))
}

async fn upsert_course(
    State(state): State<AppState>,
    Json(item): Json<CourseItem>,
) -> Result<Json<Value>, ApiError> {
    let db = state.db()?;
    db.upsert_course_item(&item)?;
    Ok(Json(
        json!({"status": "ok", "courses": db.list_course_shelf()?}),
    ))
}

async fn resume_course(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let db = state.db()?;
    let courses = db.list_course_shelf()?;
    let item = courses
        .into_iter()
        .find(|course| course.playlist_or_video_id == id)
        .ok_or_else(|| ApiError::not_found("course item not found"))?;
    let url = format!(
        "http://localhost:{DEFAULT_PORT}/study?id={}&token={}",
        item.playlist_or_video_id,
        state.session_token()
    );
    Ok(Json(json!({"study_url": url, "course": item})))
}

#[derive(Deserialize)]
struct EnergyRequest {
    study_date: String,
    energy_tag: Option<String>,
}

async fn set_energy_tag(
    State(state): State<AppState>,
    Json(payload): Json<EnergyRequest>,
) -> Result<Json<Value>, ApiError> {
    let tag = payload.energy_tag.unwrap_or_default();
    if !tag.is_empty() && !ENERGY_TAGS.contains(&tag.as_str()) {
        return Err(ApiError::bad_request("unknown energy tag"));
    }
    let db = state.db()?;
    let mut summary = db
        .get_daily_summary(&payload.study_date)?
        .unwrap_or_else(|| DailySummary::empty(payload.study_date.clone(), now_ms()));
    summary.energy_tag = if tag.is_empty() { None } else { Some(tag) };
    summary.reconciled_utc = now_ms();
    db.upsert_daily_summary(&summary)?;
    Ok(Json(json!({"status": "ok", "summary": summary})))
}

#[derive(Deserialize)]
struct AmnestyRequest {
    study_date: String,
    adjusted_min: f64,
    reason: String,
}

async fn record_amnesty_http(
    State(state): State<AppState>,
    Json(payload): Json<AmnestyRequest>,
) -> Result<Json<Value>, ApiError> {
    if !payload.adjusted_min.is_finite()
        || payload.adjusted_min <= 0.0
        || payload.adjusted_min > 24.0 * 60.0
    {
        return Err(ApiError::bad_request(
            "adjusted_min must be between 0 and 1440",
        ));
    }
    let db = state.db()?;
    let now = now_ms();
    let entry = crate::model::AmnestyEntry {
        amnesty_id: format!("amnesty:{}:{now}", payload.study_date),
        study_date: payload.study_date.clone(),
        adjusted_min_millis: (payload.adjusted_min * 60_000.0).round() as i64,
        reason: payload.reason,
        created_utc: now,
    };
    match db.record_amnesty(&entry) {
        Ok(()) => {}
        Err(DbError::AmnestyCooldown) => {
            return Err(ApiError::conflict(
                "Amnesty was already used in the last rolling 7 days",
            ));
        }
        Err(error) => return Err(error.into()),
    }
    let date = NaiveDate::parse_from_str(&payload.study_date, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("study_date must be YYYY-MM-DD"))?;
    let cutoff = db.cutoff_hour()?;
    let summary = reconcile_and_store(&db, date, cutoff, local_offset_seconds(date, cutoff))?;
    Ok(Json(json!({"status": "ok", "summary": summary})))
}

async fn get_settings(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let db = state.db()?;
    Ok(Json(json!({
        "settings": db.list_settings()?,
        "paired_devices": db.list_paired_devices()?.into_iter().map(|device| json!({
            "device_id": device.device_id,
            "device_name": device.device_name,
            "mdns_host": device.mdns_host,
            "tailscale_ip": device.tailscale_ip,
            "port": device.port,
            "clock_offset_ms": device.clock_offset_ms,
            "paired_utc": device.paired_utc,
            "last_seen_utc": device.last_seen_utc,
            "has_token": !device.token.is_empty(),
        })).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
struct SettingsRequest {
    settings: HashMap<String, String>,
}

async fn set_settings(
    State(state): State<AppState>,
    Json(payload): Json<SettingsRequest>,
) -> Result<Json<Value>, ApiError> {
    let allowed = [
        "logical_day_cutoff_hour",
        "daytime_lock",
        "auto_backup_enabled",
        "desk_paper_mode",
    ];
    let db = state.db()?;
    for (key, value) in &payload.settings {
        if !allowed.contains(&key.as_str()) {
            return Err(ApiError::bad_request(format!(
                "setting '{key}' is not editable here"
            )));
        }
        if key == "logical_day_cutoff_hour" {
            let hour: u32 = value
                .parse()
                .map_err(|_| ApiError::bad_request("cutoff hour must be 0..23"))?;
            if hour > 23 {
                return Err(ApiError::bad_request("cutoff hour must be 0..23"));
            }
        }
        if matches!(
            key.as_str(),
            "daytime_lock" | "auto_backup_enabled" | "desk_paper_mode"
        ) && !matches!(value.as_str(), "true" | "false")
        {
            return Err(ApiError::bad_request(format!(
                "{key} must be true or false"
            )));
        }
    }
    for (key, value) in payload.settings {
        db.set_setting(&key, &value)?;
    }
    Ok(Json(
        json!({"status": "ok", "settings": db.list_settings()?}),
    ))
}

async fn emergency_backup(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let db = state.db()?;
    let files = export_bundle(&db)?;
    let encoded: serde_json::Map<String, Value> = files
        .into_iter()
        .map(|(name, bytes)| {
            (
                name,
                Value::String(base64::engine::general_purpose::STANDARD.encode(bytes)),
            )
        })
        .collect();
    Ok(Json(json!({
        "status": "ok",
        "notice": "Emergency backup contains only FocusLedger CSVs. No personal files are read.",
        "files_base64": encoded,
    })))
}

#[derive(Deserialize)]
struct ImportRequest {
    files_base64: HashMap<String, String>,
    #[serde(default)]
    replace: bool,
}

async fn import_backup_http(
    State(state): State<AppState>,
    Json(payload): Json<ImportRequest>,
) -> Result<Json<Value>, ApiError> {
    let mut files = std::collections::BTreeMap::new();
    for (name, encoded) in payload.files_base64 {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded.as_bytes())
            .map_err(|_| ApiError::bad_request(format!("{name} is not valid base64")))?;
        files.insert(name, bytes);
    }
    let now = now_ms();
    let options = if payload.replace {
        let dir = state
            .db_path()
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("backups");
        ImportOptions::full_replace(now, dir)
    } else {
        ImportOptions::smart_merge(now)
    };
    let report = import_csv_files(&state.db()?, &files, &options)?;
    Ok(Json(json!({
        "status": "ok",
        "mode": report.mode_name(),
        "files_imported": report.files_imported,
        "intervals_inserted": report.intervals_inserted,
        "intervals_coalesced": report.intervals_coalesced,
        "rules_inserted": report.rules_inserted,
        "rules_updated": report.rules_updated,
        "shelf_inserted": report.shelf_inserted,
        "shelf_updated": report.shelf_updated,
        "summaries_written": report.summaries_written,
        "snapshot_path": report.snapshot_path.map(|p| p.display().to_string()),
    })))
}

async fn backup_local_now(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let db = state.db()?;
    let date = local_study_date(now_ms(), db.cutoff_hour()?);
    let root = crate::onboarding::default_backup_root();
    let folder = crate::backup::store::write_local_backup(&db, &root, date)?;
    Ok(Json(json!({
        "status": "ok",
        "folder": folder.display().to_string(),
        "root": root.display().to_string(),
        "study_date": date.format("%Y-%m-%d").to_string(),
    })))
}

// ----------------------------------------------------------------------
// Google Drive backups (optional, drive.file scope only)
// ----------------------------------------------------------------------

async fn drive_status(State(state): State<AppState>) -> Json<Value> {
    let configured = state.drive_config().is_some();
    let connected = state.drive_token_store().load().is_some();
    let message = if !configured {
        "Google Drive is not configured. Set FOCUSLEDGER_GOOGLE_CLIENT_ID, or use local CSV export."
    } else if connected {
        "Google Drive is connected."
    } else {
        "Google Drive is ready to connect."
    };
    Json(json!({
        "configured": configured,
        "connected": connected,
        "folder": drive::FOLDER_NAME,
        "scope": drive::DRIVE_SCOPE,
        "message": message,
    }))
}

async fn drive_connect(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let config = state
        .drive_config()
        .ok_or_else(|| ApiError::from(DriveError::NotConfigured))?;
    let auth_state = random_hex(16);
    let pkce = Pkce::generate();
    let auth_url = drive::build_auth_url(&config, &auth_state, &pkce)?;
    *state.inner.drive_auth.lock().await = Some(PendingDriveAuth {
        state: auth_state,
        pkce,
        created_utc_ms: now_ms(),
    });
    Ok(Json(json!({
        "status": "ok",
        "auth_url": auth_url,
        "folder": drive::FOLDER_NAME,
        "scope": drive::DRIVE_SCOPE,
    })))
}

async fn drive_callback(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<axum::response::Html<String>, ApiError> {
    if let Some(error) = params.get("error") {
        return Err(ApiError::bad_request(format!(
            "Google Drive authorization was not granted ({error})."
        )));
    }
    let code = params
        .get("code")
        .filter(|code| !code.is_empty())
        .ok_or_else(|| ApiError::bad_request("Missing Google authorization code."))?;
    let returned_state = params.get("state").cloned().unwrap_or_default();
    let pending = { state.inner.drive_auth.lock().await.take() };
    let Some(pending) = pending else {
        return Err(ApiError::bad_request(
            "No Google Drive connection is waiting. Start again from FocusLedger.",
        ));
    };
    if now_ms() - pending.created_utc_ms > DRIVE_AUTH_TTL_MS {
        return Err(ApiError::bad_request(
            "The Google Drive connection attempt expired. Start again from FocusLedger.",
        ));
    }
    if !constant_time_eq(&pending.state, &returned_state) {
        return Err(ApiError::bad_request(
            "Google Drive sign-in state did not match this session.",
        ));
    }
    let config = state
        .drive_config()
        .ok_or_else(|| ApiError::from(DriveError::NotConfigured))?;
    let token = drive::exchange_code(
        &state.inner.drive_http,
        &config,
        code,
        &pending.pkce,
        now_ms(),
    )
    .await?;
    state.drive_token_store().save(&token)?;
    Ok(axum::response::Html(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>FocusLedger · Google Drive</title></head>\
         <body style=\"font-family:system-ui;background:#0B0D10;color:#e5e7eb;padding:40px\">\
         <h1 style=\"color:#10B981\">Google Drive connected</h1>\
         <p>FocusLedger can now read and write only its own files in <code>/FocusLedger Backups/</code>.</p>\
         <p>You can close this window and return to FocusLedger.</p>\
         <script>window.setTimeout(function(){window.close();},1200);</script></body></html>"
            .to_string(),
    ))
}

async fn drive_access_token(state: &AppState) -> Result<(DriveConfig, String), ApiError> {
    let config = state
        .drive_config()
        .ok_or_else(|| ApiError::from(DriveError::NotConfigured))?;
    let store = state.drive_token_store();
    let token = drive::ensure_fresh_token(&state.inner.drive_http, &config, &store, now_ms())
        .await
        .map_err(|error| match error {
            DriveError::NotConfigured => {
                ApiError::unauthorized("Google Drive is not connected. Use Connect first.")
            }
            other => ApiError::from(other),
        })?;
    Ok((config, token.access_token))
}

async fn drive_backup(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    // Export first, then release the SQLite handle before awaiting the network.
    let (date, files) = {
        let db = state.db()?;
        let date = local_study_date(now_ms(), db.cutoff_hour()?)
            .format("%Y-%m-%d")
            .to_string();
        let files = export_bundle(&db)?;
        (date, files)
    };
    let (config, access_token) = drive_access_token(&state).await?;
    let summary = drive::upload_backup(
        &state.inner.drive_http,
        &config,
        &access_token,
        &files,
        &date,
    )
    .await?;
    Ok(Json(json!({
        "status": "ok",
        "folder": summary.folder,
        "study_date": date,
        "files": summary.files,
    })))
}

async fn drive_restore(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let (config, access_token) = drive_access_token(&state).await?;
    let backup = drive::download_backup(&state.inner.drive_http, &config, &access_token).await?;
    // Validate everything in memory, then Smart Merge. No await after opening SQLite.
    let bundle = parse_bundle(&backup.files)?;
    let db = state.db()?;
    let options = ImportOptions {
        mode: ImportMode::SmartMerge,
        snapshot_dir: None,
        now_utc_ms: now_ms(),
        tz_offset_seconds: None,
    };
    let report = import_bundle(&db, &bundle, &options)?;
    Ok(Json(json!({
        "status": "ok",
        "mode": report.mode_name(),
        "folder": backup.folder,
        "files_imported": report.files_imported,
        "intervals_inserted": report.intervals_inserted,
        "intervals_coalesced": report.intervals_coalesced,
        "rules_inserted": report.rules_inserted,
        "rules_updated": report.rules_updated,
        "shelf_inserted": report.shelf_inserted,
        "shelf_updated": report.shelf_updated,
        "summaries_written": report.summaries_written,
    })))
}

async fn drive_disconnect(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    state.drive_token_store().clear()?;
    *state.inner.drive_auth.lock().await = None;
    Ok(Json(json!({"status": "ok", "connected": false})))
}

// ----------------------------------------------------------------------
// Clean Player and YouTube rescue
// ----------------------------------------------------------------------

#[derive(Deserialize)]
struct RescueRequest {
    url: String,
    #[serde(default)]
    browser: Option<String>,
    #[serde(default)]
    close_original: Option<bool>,
}

#[derive(Serialize, Deserialize)]
struct OEmbed {
    title: String,
    author_name: Option<String>,
}

async fn fetch_video_oembed(state: &AppState, video_id: &str) -> Option<OEmbed> {
    let url = format!(
        "https://www.youtube.com/oembed?url=https://www.youtube.com/watch?v={video_id}&format=json"
    );
    let response = state.inner.client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json::<OEmbed>().await.ok()
}

async fn player_rescue(
    State(state): State<AppState>,
    Json(payload): Json<RescueRequest>,
) -> Result<Json<Value>, ApiError> {
    let media = youtube_media_ref(&payload.url)
        .ok_or_else(|| ApiError::bad_request("not a YouTube watch, playlist, or Shorts URL"))?;
    let db = state.db()?;
    let now = now_ms();
    let existing = db.list_course_shelf()?;
    let (id, url, title, playlist_json) = match &media {
        MediaRef::Video { id } => {
            let title = fetch_video_oembed(&state, id)
                .await
                .map(|meta| meta.title)
                .unwrap_or_else(|| format!("Saved video {id}"));
            (
                id.clone(),
                format!("https://www.youtube-nocookie.com/embed/{id}"),
                title,
                None,
            )
        }
        MediaRef::Playlist { id } => (
            id.clone(),
            format!("https://www.youtube-nocookie.com/embed/videoseries?list={id}"),
            format!("Saved playlist {id}"),
            Some(serde_json::to_string(&json!([id])).unwrap_or_else(|_| "[]".into())),
        ),
    };
    let prior = existing
        .iter()
        .find(|course| course.playlist_or_video_id == id)
        .cloned();
    let item = CourseItem {
        playlist_or_video_id: id.clone(),
        title,
        url,
        playlist_items_json: playlist_json
            .or_else(|| prior.as_ref().and_then(|p| p.playlist_items_json.clone())),
        last_position_sec: prior.as_ref().map(|p| p.last_position_sec).unwrap_or(0),
        verified_watch_min: prior.as_ref().map(|p| p.verified_watch_min).unwrap_or(0.0),
        completed: prior.as_ref().map(|p| p.completed).unwrap_or(false),
        updated_utc: now,
    };
    db.upsert_course_item(&item)?;

    let close_requested = payload.close_original.unwrap_or(true);
    let closed_original = if close_requested {
        let browser = payload.browser.as_deref().and_then(Browser::detect);
        sensors::close_or_pause_youtube_tab(browser).unwrap_or(false)
    } else {
        false
    };

    Ok(Json(json!({
        "status": "ok",
        "course": item,
        "closed_original": closed_original,
        "study_url": format!("http://localhost:{DEFAULT_PORT}/study?id={id}&token={}", state.session_token()),
    })))
}

#[derive(Deserialize)]
struct PositionRequest {
    id: String,
    position_sec: i64,
    #[serde(default)]
    verified_delta_sec: f64,
    #[serde(default)]
    completed: bool,
}

#[derive(Deserialize)]
struct LocalStreamQuery {
    id: String,
}

fn safe_media_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
}

/// Fallback stream for lectures whose owner disabled embedding. Runs the local
/// `yt-dlp` binary directly (never through a shell) and returns a short-lived
/// googlevideo URL to the Clean Player. Nothing is uploaded anywhere.
async fn player_local_stream(
    State(state): State<AppState>,
    Query(query): Query<LocalStreamQuery>,
) -> Result<Json<Value>, ApiError> {
    if !safe_media_id(&query.id) {
        return Err(ApiError::bad_request("invalid course id"));
    }
    let db = state.db()?;
    let item = db
        .list_course_shelf()?
        .into_iter()
        .find(|course| course.playlist_or_video_id == query.id)
        .ok_or_else(|| ApiError::not_found("course item not found"))?;
    let video_id = match youtube_media_ref(&item.url)
        .or_else(|| youtube_media_ref(&format!("https://www.youtube.com/watch?v={}", item.playlist_or_video_id)))
    {
        Some(MediaRef::Video { id }) if safe_media_id(&id) => id,
        Some(MediaRef::Playlist { .. }) => {
            return Err(ApiError::bad_request(
                "Playlists play through the private embed. The yt-dlp fallback supports single videos only.",
            ))
        }
        _ => return Err(ApiError::bad_request("this course item has no single video to stream")),
    };
    let watch_url = format!("https://www.youtube.com/watch?v={video_id}");
    let binary = std::env::var("FOCUSLEDGER_YTDLP").unwrap_or_else(|_| "yt-dlp".to_string());
    let joined = tokio::time::timeout(
        Duration::from_secs(25),
        tokio::task::spawn_blocking(move || {
            std::process::Command::new(binary)
                .args([
                    "-g",
                    "--no-playlist",
                    "--no-warnings",
                    "-f",
                    "best[ext=mp4]/best[height<=720]/best",
                    &watch_url,
                ])
                .output()
        }),
    )
    .await
    .map_err(|_| {
        ApiError::unavailable(
            "yt-dlp timed out after 25 seconds. Try again or use a video that allows embedding.",
        )
    })?
    .map_err(|error| ApiError::internal(format!("yt-dlp task failed: {error}")))?;
    let output = match joined {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ApiError::unavailable(
                "yt-dlp was not found on PATH. Install yt-dlp to play videos that block embedding, or use the YouTube embed.",
            ))
        }
        Err(error) => return Err(ApiError::internal(format!("could not start yt-dlp: {error}"))),
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim().lines().last().unwrap_or("unknown error");
        return Err(ApiError::bad_request(format!(
            "yt-dlp could not create a stream for this video: {detail}"
        )));
    }
    let stream_url = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("http://") || line.starts_with("https://"))
        .map(str::to_string)
        .ok_or_else(|| ApiError::internal("yt-dlp returned no stream URL"))?;
    Ok(Json(json!({
        "stream_url": stream_url,
        "mode": "yt_dlp",
        "course_id": item.playlist_or_video_id,
    })))
}

async fn player_position(
    State(state): State<AppState>,
    Json(payload): Json<PositionRequest>,
) -> Result<Json<Value>, ApiError> {
    if payload.position_sec < 0
        || !payload.verified_delta_sec.is_finite()
        || payload.verified_delta_sec < 0.0
    {
        return Err(ApiError::bad_request(
            "position and verified delta must be non-negative",
        ));
    }
    let db = state.db()?;
    let mut item = db
        .list_course_shelf()?
        .into_iter()
        .find(|course| course.playlist_or_video_id == payload.id)
        .ok_or_else(|| ApiError::not_found("course item not found"))?;
    item.last_position_sec = payload.position_sec;
    // Client reports at most 5 s between pings; cap the verified credit so a
    // forged request cannot inflate watch minutes.
    item.verified_watch_min += payload.verified_delta_sec.clamp(0.0, 5.0) / 60.0;
    item.completed |= payload.completed;
    item.updated_utc = now_ms();
    db.upsert_course_item(&item)?;
    Ok(Json(json!({"status": "ok", "course": item})))
}

#[derive(Deserialize)]
struct AutoPauseRequest {
    #[serde(default = "default_true")]
    pause: bool,
    reason: Option<String>,
}

fn default_true() -> bool {
    true
}

async fn player_auto_pause(
    State(state): State<AppState>,
    Json(payload): Json<AutoPauseRequest>,
) -> Result<Json<Value>, ApiError> {
    if payload.pause {
        state.pause_players(payload.reason.as_deref().unwrap_or("daemon"));
    } else {
        state.resume_players();
    }
    Ok(Json(json!({"status": "ok", "paused": payload.pause})))
}

async fn player_ws(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_player_socket(socket, state))
}

async fn handle_player_socket(socket: WebSocket, state: AppState) {
    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.subscribe_player();
    // Initial state lets the player show the focus dot immediately.
    let initial = json!({"cmd": "status", "paused": false}).to_string();
    if sender.send(Message::Text(initial.into())).await.is_err() {
        return;
    }
    let send_task = tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(message) => {
                    if sender.send(Message::Text(message.into())).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    // The player never sends commands; drain client messages until it disconnects.
    while let Some(Ok(message)) = receiver.next().await {
        if matches!(message, Message::Close(_)) {
            break;
        }
    }
    send_task.abort();
}

// ----------------------------------------------------------------------
// QR pairing, HMAC auth, ping, and sync
// ----------------------------------------------------------------------

/// List FocusLedger instances currently visible over mDNS on the local
/// network (excluding this desktop). Bounded to a short browse window.
async fn discover_services(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let own_id = state.local_device_id().ok();
    let exclude = own_id.clone();
    let services = tokio::task::spawn_blocking(move || {
        crate::discovery::browse_for(std::time::Duration::from_millis(700), exclude.as_deref())
    })
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or_default();
    Ok(Json(json!({
        "services": services,
        "self": {
            "device_id": own_id,
            "device_name": local_hostname()
                .map(|host| host.trim_end_matches(".local").to_string())
                .unwrap_or_else(|| "FocusLedger Desktop".to_string()),
            "mdns_host": local_hostname(),
            "mdns_service": state.mdns_fullname(),
            "tailscale_ip": tailscale_ip(),
            "port": state.listen_port(),
        }
    })))
}

async fn pair_new(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let now = now_ms();
    let offer = PairingOffer {
        device_id: state.local_device_id()?,
        device_name: local_hostname()
            .map(|host| host.trim_end_matches(".local").to_string())
            .unwrap_or_else(|| "FocusLedger Desktop".to_string()),
        mdns_host: local_hostname(),
        tailscale_ip: tailscale_ip(),
        port: state.listen_port(),
        token: random_hex(32), // 256-bit X-Focus-Token
        expires_utc_ms: now + PAIRING_TTL_MS,
    };
    *state.inner.pairing.lock().await = Some(offer.clone());
    Ok(Json(json!({
        "offer": offer,
        "qr_payload": {
            "device_id": offer.device_id,
            "mdns_host": offer.mdns_host,
            "tailscale_ip": offer.tailscale_ip,
            "port": offer.port,
            "token": offer.token,
        }
    })))
}

#[derive(Deserialize)]
struct PairConfirmRequest {
    device_id: String,
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    mdns_host: Option<String>,
    #[serde(default)]
    tailscale_ip: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    clock_offset_ms: Option<i64>,
    #[serde(default)]
    device_token: Option<String>,
}

async fn pair_confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let payload: PairConfirmRequest = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("invalid pairing confirmation JSON"))?;
    let now = now_ms();
    let mut guard = state.inner.pairing.lock().await;
    let offer = guard
        .clone()
        .filter(|offer| offer.expires_utc_ms > now)
        .ok_or_else(|| ApiError::unauthorized("no active pairing offer; request a new QR code"))?;
    // The phone proves it scanned the QR by presenting the 256-bit pairing token
    // in the confirmation body (`device_token`) or the X-Focus-Token header.
    let presented = headers
        .get("x-focus-token")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .or(payload.device_token)
        .unwrap_or_default();
    if !constant_time_eq(&presented, &offer.token) {
        return Err(ApiError::unauthorized("pairing token mismatch"));
    }
    if payload.device_id.trim().is_empty() {
        return Err(ApiError::bad_request("device_id must not be empty"));
    }
    let device = PairedDevice {
        device_id: payload.device_id.clone(),
        device_name: payload
            .device_name
            .unwrap_or_else(|| "Android phone".to_string()),
        mdns_host: payload.mdns_host,
        tailscale_ip: payload.tailscale_ip,
        port: payload.port.unwrap_or(DEFAULT_PORT),
        token: offer.token.clone(),
        clock_offset_ms: payload.clock_offset_ms.unwrap_or(0),
        paired_utc: now,
        last_seen_utc: None,
    };
    state.db()?.upsert_paired_device(&device)?;
    *guard = None;
    Ok(Json(json!({
        "status": "ok",
        "device_id": device.device_id,
        "paired_utc": device.paired_utc,
        "server_utc_ms": now,
    })))
}

fn find_device_by_token(db: &Db, token: &str) -> Result<Option<PairedDevice>, ApiError> {
    Ok(db
        .list_paired_devices()?
        .into_iter()
        .find(|device| constant_time_eq(&device.token, token)))
}

/// Verify `X-Focus-Token`, timestamp skew, and HMAC-SHA256 over
/// `"{timestamp}.{raw_body}"`.
fn authenticate(
    state: &AppState,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<PairedDevice, ApiError> {
    let token = headers
        .get("x-focus-token")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| ApiError::unauthorized("missing X-Focus-Token"))?;
    let timestamp = headers
        .get("x-focus-timestamp")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| ApiError::unauthorized("missing X-Focus-Timestamp"))?;
    let timestamp_ms: i64 = timestamp
        .parse()
        .map_err(|_| ApiError::unauthorized("X-Focus-Timestamp must be epoch milliseconds"))?;
    if (now_ms() - timestamp_ms).abs() > AUTH_SKEW_MS {
        return Err(ApiError::unauthorized("stale or future X-Focus-Timestamp"));
    }
    let signature = headers
        .get("x-focus-signature")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| ApiError::unauthorized("missing X-Focus-Signature"))?;
    let device = find_device_by_token(&state.db()?, token)?
        .ok_or_else(|| ApiError::unauthorized("unknown X-Focus-Token"))?;
    let body =
        std::str::from_utf8(raw_body).map_err(|_| ApiError::bad_request("body must be UTF-8"))?;
    let expected = hmac_hex(token, &format!("{timestamp}.{body}"));
    if !constant_time_eq(signature, &expected) {
        return Err(ApiError::unauthorized("invalid X-Focus-Signature"));
    }
    Ok(device)
}

#[derive(Deserialize)]
struct PhonePing {
    device_id: String,
    unlocked_utc: i64,
    #[serde(default)]
    foreground_package: Option<String>,
}

async fn phone_ping(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let device = authenticate(&state, &headers, &body)?;
    let payload: PhonePing = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("invalid phone ping JSON"))?;
    if payload.device_id != device.device_id {
        return Err(ApiError::unauthorized(
            "device_id does not match the paired token",
        ));
    }
    let db = state.db()?;
    let server_utc = now_ms();
    let mut updated = device.clone();
    updated.last_seen_utc = Some(server_utc);
    // The ping is sent immediately on unlock, so this is a coarse clock hint.
    updated.clock_offset_ms = server_utc
        .saturating_sub(payload.unlocked_utc)
        .clamp(-60_000, 60_000);
    db.upsert_paired_device(&updated)?;
    let active = is_study_active(&state, &db)?;
    Ok(Json(json!({
        "study_active": active,
        "grace_sec": 15,
        "server_utc": server_utc,
        "clock_offset_ms": updated.clock_offset_ms,
        "foreground_package": payload.foreground_package,
    })))
}

#[derive(Deserialize)]
struct SyncInterval {
    interval_id: String,
    start_utc: i64,
    end_utc: i64,
    category: String,
    app_or_domain: String,
    #[serde(default)]
    window_title: Option<String>,
    source: String,
}

#[derive(Deserialize)]
struct SyncGlance {
    glance_id: String,
    utc_ts: i64,
}

#[derive(Deserialize)]
struct SyncBatch {
    protocol: Option<u32>,
    device_id: String,
    #[serde(default)]
    batch_id: Option<String>,
    #[serde(default)]
    intervals: Vec<SyncInterval>,
    #[serde(default)]
    glances: Vec<SyncGlance>,
}

async fn sync_batch(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let device = authenticate(&state, &headers, &body)?;
    let payload: SyncBatch = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("invalid sync batch JSON"))?;
    if payload.device_id != device.device_id {
        return Err(ApiError::unauthorized(
            "device_id does not match the paired token",
        ));
    }
    if payload.protocol.unwrap_or(1) != 1 {
        return Err(ApiError::bad_request("unsupported sync protocol"));
    }
    let db = state.db()?;
    let cutoff = db.cutoff_hour()?;
    let mut dates = std::collections::BTreeSet::new();
    let mut accepted_intervals = 0usize;
    for row in &payload.intervals {
        let category = row
            .category
            .parse()
            .map_err(|e: String| ApiError::bad_request(e))?;
        let source: Source = row
            .source
            .parse()
            .map_err(|e: String| ApiError::bad_request(e))?;
        if !source.is_phone_side() {
            return Err(ApiError::bad_request(
                "phone sync only accepts phone-side sources",
            ));
        }
        let interval = RawInterval {
            interval_id: row.interval_id.clone(),
            device_id: device.device_id.clone(),
            start_utc: row.start_utc,
            end_utc: row.end_utc,
            category,
            app_or_domain: row.app_or_domain.clone(),
            window_title: row.window_title.clone(),
            source,
        };
        interval.validate().map_err(ApiError::bad_request)?;
        db.upsert_raw_interval(&interval)?;
        accepted_intervals += 1;
        let aligned_start = interval.start_utc + device.clock_offset_ms;
        let aligned_end = interval.end_utc + device.clock_offset_ms;
        for t in [aligned_start, (aligned_end - 1).max(aligned_start)] {
            let guess = local_study_date(t, cutoff);
            let tz = local_offset_seconds(guess, cutoff);
            dates.insert(study_date_for_utc(t, cutoff, tz));
        }
    }
    let mut accepted_glances = 0usize;
    for glance in &payload.glances {
        if !glance.glance_id.is_empty() {
            db.add_phone_glance(&PhoneGlance {
                glance_id: glance.glance_id.clone(),
                device_id: device.device_id.clone(),
                utc_ts: glance.utc_ts,
            })?;
            accepted_glances += 1;
        }
    }
    for date in dates {
        reconcile_and_store(&db, date, cutoff, local_offset_seconds(date, cutoff))?;
    }
    Ok(Json(json!({
        "status": "ok",
        "batch_id": payload.batch_id,
        "accepted_intervals": accepted_intervals,
        "accepted_glances": accepted_glances,
        "server_utc": now_ms(),
    })))
}

async fn sync_export(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let _device = authenticate(&state, &headers, b"")?;
    let files = export_bundle(&state.db()?)?;
    let encoded: serde_json::Map<String, Value> = files
        .into_iter()
        .map(|(name, bytes)| {
            (
                name,
                Value::String(base64::engine::general_purpose::STANDARD.encode(bytes)),
            )
        })
        .collect();
    Ok(Json(json!({
        "protocol": 1,
        "files": encoded,
    })))
}

#[derive(Deserialize)]
struct SyncImport {
    protocol: Option<u32>,
    #[serde(default)]
    files: HashMap<String, String>,
}

async fn sync_import(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let device = authenticate(&state, &headers, &body)?;
    let payload: SyncImport = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("invalid backup import JSON"))?;
    if payload.protocol.unwrap_or(1) != 1 {
        return Err(ApiError::bad_request("unsupported sync protocol"));
    }
    let mut files = std::collections::BTreeMap::new();
    for (name, encoded) in payload.files {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded.as_bytes())
            .map_err(|_| ApiError::bad_request(format!("{name} is not valid base64")))?;
        files.insert(name, bytes);
    }
    let bundle = parse_bundle(&files)?;
    let report =
        crate::backup::import_bundle(&state.db()?, &bundle, &ImportOptions::smart_merge(now_ms()))?;
    Ok(Json(json!({
        "status": "ok",
        "device_id": device.device_id,
        "files_imported": report.files_imported,
        "summaries_written": report.summaries_written,
        "recomputed_dates": report.recomputed_dates,
    })))
}

// ----------------------------------------------------------------------
// Integration tests
// ----------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn test_state() -> (tempfile::TempDir, AppState) {
        let dir = tempdir().unwrap();
        let state = AppState::new(dir.path().join("focus.db")).unwrap();
        (dir, state)
    }

    #[tokio::test]
    async fn desktop_identity_is_stable_and_shared_with_pairing_qr() {
        let (_dir, state) = test_state();
        state.set_listen_port(5321);
        let first = pair_new(State(state.clone())).await.unwrap().0;
        let second = pair_new(State(state.clone())).await.unwrap().0;
        let id = state.local_device_id().unwrap();
        assert!(id.starts_with("desktop-"));
        assert_eq!(first["offer"]["device_id"], id);
        assert_eq!(second["offer"]["device_id"], id);
        assert_eq!(first["qr_payload"]["device_id"], id);
        assert_eq!(first["offer"]["port"], 5321);
        assert_eq!(first["qr_payload"]["port"], 5321);
        assert_ne!(first["offer"]["token"], second["offer"]["token"]);
    }

    #[tokio::test]
    async fn discover_endpoint_reports_self_and_works_without_lan() {
        let (_dir, state) = test_state();
        state.set_listen_port(4321);
        let body = discover_services(State(state.clone())).await.unwrap().0;
        assert_eq!(body["self"]["device_id"], state.local_device_id().unwrap());
        assert_eq!(body["self"]["port"], 4321);
        assert!(body["services"].is_array());
    }

    #[test]
    fn hmac_helper_matches_known_sha256_vector_and_constant_time_compare() {
        let signature = hmac_hex("key", "The quick brown fox jumps over the lazy dog");
        assert_eq!(
            signature,
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
        assert!(constant_time_eq(&signature, &signature));
        assert!(!constant_time_eq(&signature, &signature[..63]));
    }

    #[test]
    fn player_commands_broadcast_pause_and_resume_to_all_clients() {
        let (_dir, state) = test_state();
        let mut rx = state.subscribe_player();
        state.pause_players("camera_away");
        let message: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(message["cmd"], "pause");
        assert_eq!(message["reason"], "camera_away");
        state.resume_players();
        let message: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(message["cmd"], "resume");
    }

    #[test]
    fn pairing_offer_token_is_256_bit_and_confirm_pairs_once() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let (_dir, state) = test_state();
            let response = pair_new(State(state.clone())).await.unwrap().0;
            let token = response["offer"]["token"].as_str().unwrap().to_string();
            assert_eq!(token.len(), 64);
            assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
            let device_id = response["offer"]["device_id"].as_str().unwrap().to_string();

            // Wrong token is rejected.
            let body = json!({"device_id": "pixel-9", "device_name": "Pixel 9", "device_token": "00".repeat(32)}).to_string();
            let headers = HeaderMap::new();
            let result = pair_confirm(State(state.clone()), headers.clone(), Bytes::from(body)).await;
            assert!(matches!(result, Err(ApiError { status: StatusCode::UNAUTHORIZED, .. })));

            let body = json!({"device_id": "pixel-9", "device_name": "Pixel 9", "device_token": token}).to_string();
            let _ = pair_confirm(State(state.clone()), headers.clone(), Bytes::from(body)).await.unwrap();
            let devices = state.db().unwrap().list_paired_devices().unwrap();
            assert_eq!(devices.len(), 1);
            assert_eq!(devices[0].device_id, "pixel-9");
            assert_eq!(devices[0].token, token);

            // A pairing offer is single-use and overwritten by new_pair.
            let again = json!({"device_id": "pixel-9", "device_token": token}).to_string();
            assert!(pair_confirm(State(state.clone()), headers, Bytes::from(again)).await.is_err());
            let _ = device_id;
        });
    }

    fn signed_headers(token: &str, body: &str) -> HeaderMap {
        let timestamp = now_ms().to_string();
        let signature = hmac_hex(token, &format!("{timestamp}.{body}"));
        let mut headers = HeaderMap::new();
        headers.insert("x-focus-token", token.parse().unwrap());
        headers.insert("x-focus-timestamp", timestamp.parse().unwrap());
        headers.insert("x-focus-signature", signature.parse().unwrap());
        headers
    }

    fn pair_test_device(state: &AppState) -> PairedDevice {
        let device = PairedDevice {
            device_id: "pixel-9".into(),
            device_name: "Pixel 9".into(),
            mdns_host: Some("pixel.local".into()),
            tailscale_ip: None,
            port: DEFAULT_PORT,
            token: "ab".repeat(32),
            clock_offset_ms: 0,
            paired_utc: now_ms(),
            last_seen_utc: None,
        };
        state.db().unwrap().upsert_paired_device(&device).unwrap();
        device
    }

    #[test]
    fn hmac_auth_rejects_bad_signature_stale_timestamp_and_wrong_device() {
        let (_dir, state) = test_state();
        let device = pair_test_device(&state);
        let body = json!({"device_id": device.device_id, "unlocked_utc": now_ms()}).to_string();
        let mut headers = signed_headers(&device.token, &body);
        assert!(authenticate(&state, &headers, body.as_bytes()).is_ok());

        let mut tampered = body.clone().into_bytes();
        tampered.push(b' ');
        assert!(authenticate(&state, &headers, &tampered).is_err());

        headers.insert("x-focus-signature", "00".repeat(32).parse().unwrap());
        assert!(authenticate(&state, &headers, body.as_bytes()).is_err());

        let old = (now_ms() - 10 * 60 * 1000).to_string();
        let mut stale = signed_headers(&device.token, &body);
        stale.insert("x-focus-timestamp", old.parse().unwrap());
        assert!(authenticate(&state, &stale, body.as_bytes()).is_err());
    }

    #[test]
    fn phone_ping_returns_grace_and_clock_offset_while_study_is_active() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let (_dir, state) = test_state();
            let device = pair_test_device(&state);
            state.set_study_active(true);
            let body = json!({"device_id": device.device_id, "unlocked_utc": now_ms(), "foreground_package": "com.instagram.android"}).to_string();
            let headers = signed_headers(&device.token, &body);
            let response = phone_ping(State(state.clone()), headers, Bytes::from(body)).await.unwrap().0;
            assert_eq!(response["study_active"], true);
            assert_eq!(response["grace_sec"], 15);
            assert!(response["clock_offset_ms"].as_i64().unwrap().abs() < 1000);
            assert!(state.db().unwrap().list_paired_devices().unwrap()[0].last_seen_utc.is_some());
        });
    }

    #[test]
    fn sync_batch_upserts_phone_intervals_glances_and_reconciles() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let (_dir, state) = test_state();
            let device = pair_test_device(&state);
            let db = state.db().unwrap();
            // Desktop study block 04:00-05:00 UTC, with the phone clock 5 minutes fast.
            let day_start = 1_768_017_600_000i64;
            let mut paired = device.clone();
            paired.clock_offset_ms = 5 * 60_000;
            db.upsert_paired_device(&paired).unwrap();
            db.upsert_raw_interval(&RawInterval::new(
                "desk",
                day_start,
                day_start + 60 * 60_000,
                crate::model::Category::Study,
                "docs.google.com",
                None,
                Source::LiveDesktop,
            ))
            .unwrap();
            // Phone reports 04:10-04:20 by its fast clock, which aligns to 04:05-04:15.
            let start = day_start + 10 * 60_000;
            let end = day_start + 20 * 60_000;
            let interval_id = format!("pixel-9:{start}:usagestats_backfill");
            let body = json!({
                "protocol": 1,
                "device_id": "pixel-9",
                "batch_id": "batch-1",
                "intervals": [{
                    "interval_id": interval_id,
                    "start_utc": start,
                    "end_utc": end,
                    "category": "phone_leakage",
                    "app_or_domain": "com.instagram.android",
                    "window_title": null,
                    "source": "usagestats_backfill"
                }],
                "glances": [{"glance_id": "g1", "utc_ts": day_start + 30 * 60_000}]
            })
            .to_string();
            let headers = signed_headers(&paired.token, &body);
            let response = sync_batch(State(state.clone()), headers, Bytes::from(body))
                .await
                .unwrap()
                .0;
            assert_eq!(response["accepted_intervals"], 1);
            assert_eq!(response["accepted_glances"], 1);

            // Sync is idempotent for the same deterministic interval/glance IDs.
            let body2 = json!({
                "protocol": 1, "device_id": "pixel-9", "batch_id": "batch-1",
                "intervals": [{
                    "interval_id": format!("pixel-9:{start}:usagestats_backfill"),
                    "start_utc": start, "end_utc": end, "category": "phone_leakage",
                    "app_or_domain": "com.instagram.android", "source": "usagestats_backfill"
                }],
                "glances": [{"glance_id": "g1", "utc_ts": day_start + 30 * 60_000}]
            })
            .to_string();
            let headers2 = signed_headers(&paired.token, &body2);
            let _ = sync_batch(State(state.clone()), headers2, Bytes::from(body2))
                .await
                .unwrap();
            let db = state.db().unwrap();
            assert_eq!(db.list_raw_intervals().unwrap().len(), 2);
            assert_eq!(db.list_phone_glances().unwrap().len(), 1);
            let summary = db.get_daily_summary("2026-01-10").unwrap().unwrap();
            assert_eq!(summary.gross_desk_min, 60.0);
            assert_eq!(summary.phone_leakage_min, 10.0);
            assert_eq!(summary.true_net_focus_min, 50.0);
        });
    }

    #[test]
    fn http_routes_serve_health_dashboard_and_rule_classification() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let (_dir, state) = test_state();
            let (addr, handle) = spawn_server(state.clone(), "127.0.0.1:0".parse().unwrap())
                .await
                .unwrap();
            let client = reqwest::Client::new();
            let health: Value = client
                .get(format!("http://{addr}/api/v1/health"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(health["status"], "ok");
            assert_eq!(health["service"], "focusledger");

            let dashboard: Value = client
                .get(format!("http://{addr}/api/v1/dashboard"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(dashboard["rules"].as_array().unwrap().len(), 2);
            assert_eq!(dashboard["courses"].as_array().unwrap().len(), 0);

            let response: Value = client
                .post(format!("http://{addr}/api/v1/rules"))
                .json(&json!({"subject": "https://docs.google.com/document/d/1", "type": "domain", "label": "Study", "soft_cap_min_per_hr": 0}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(response["rule"]["rule_key"], "docs.google.com");
            assert_eq!(response["rule"]["label"], "Study");

            // YouTube stays locked even through the HTTP API.
            let forged: Value = client
                .post(format!("http://{addr}/api/v1/rules"))
                .json(&json!({"subject": "youtube.com", "type": "domain", "label": "Study"}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(forged["rule"]["label"], "Distraction");
            assert_eq!(forged["rule"]["locked"], true);

            let scan: Value = client
                .post(format!("http://{addr}/api/v1/onboarding/auto-scan"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert!(scan["privacy_pledge"].as_str().unwrap().contains("NEVER reads your photos"));

            handle.abort();
        });
    }

    #[test]
    fn drive_routes_report_status_and_guard_connect_callback_and_restore() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let (_dir, state) = test_state();
            let (addr, handle) = spawn_server(state.clone(), "127.0.0.1:0".parse().unwrap())
                .await
                .unwrap();
            let client = reqwest::Client::new();
            let base = format!("http://{addr}");

            let status: Value = client
                .get(format!("{base}/api/v1/drive/status"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(status["folder"], "FocusLedger Backups");
            assert_eq!(
                status["scope"],
                "https://www.googleapis.com/auth/drive.file"
            );
            assert_eq!(status["connected"], false);

            if DriveConfig::from_env(state.listen_port()).is_none() {
                assert_eq!(status["configured"], false);
                let connect = client
                    .post(format!("{base}/api/v1/drive/connect"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(connect.status().as_u16(), 503);
                let backup = client
                    .post(format!("{base}/api/v1/drive/backup"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(backup.status().as_u16(), 503);
            } else {
                // Configured without a stored token: restore is unauthorized.
                let restore = client
                    .post(format!("{base}/api/v1/drive/restore"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(restore.status().as_u16(), 401);
            }

            // A callback without a pending sign-in (or with bad state) is rejected.
            let callback = client
                .get(format!(
                    "{base}/api/v1/drive/callback?code=abc&state=forged"
                ))
                .send()
                .await
                .unwrap();
            assert_eq!(callback.status().as_u16(), 400);

            // Disconnect clears the stored token and is idempotent.
            state
                .drive_token_store()
                .save(&crate::drive::TokenSet {
                    access_token: "a".into(),
                    refresh_token: None,
                    expires_at_utc_ms: 1,
                    scope: None,
                })
                .unwrap();
            assert!(state.drive_token_store().load().is_some());
            let disconnect: Value = client
                .post(format!("{base}/api/v1/drive/disconnect"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(disconnect["connected"], false);
            assert!(state.drive_token_store().load().is_none());
            handle.abort();
        });
    }
}
