//! Optional Google Drive backup with the non-sensitive `drive.file` scope.
//!
//! FocusLedger can only see files it created itself. Nothing is stored on a
//! FocusLedger server. OAuth uses PKCE (no client secret) with a loopback
//! redirect, and tokens are stored in an app-data file with owner-only
//! permissions.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use thiserror::Error;
use url::Url;

use crate::backup::csv::CANONICAL_FILES;
use crate::backup::{
    export_bundle, import_bundle, parse_bundle, BackupError, ImportMode, ImportOptions,
    ImportReport,
};
use crate::db::Db;

pub const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
pub const FOLDER_NAME: &str = "FocusLedger Backups";
pub const FOLDER_MIME: &str = "application/vnd.google-apps.folder";
pub const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const DRIVE_API_BASE: &str = "https://www.googleapis.com/drive/v3";
pub const DRIVE_UPLOAD_BASE: &str = "https://www.googleapis.com/upload/drive/v3";

#[derive(Debug, Error)]
pub enum DriveError {
    #[error("Google Drive is not configured: set FOCUSLEDGER_GOOGLE_CLIENT_ID")]
    NotConfigured,
    #[error("invalid Drive configuration: {0}")]
    InvalidConfig(String),
    #[error("OAuth error: {0}")]
    OAuth(String),
    #[error("Drive API returned HTTP {status}: {message}")]
    Api { status: u16, message: String },
    #[error("network error: {0}")]
    Http(String),
    #[error("invalid URL: {0}")]
    Url(String),
    #[error("no FocusLedger backup exists in Google Drive yet")]
    NoBackup,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("backup error: {0}")]
    Backup(#[from] BackupError),
}

impl From<url::ParseError> for DriveError {
    fn from(error: url::ParseError) -> Self {
        DriveError::Url(error.to_string())
    }
}

fn http_error(error: reqwest::Error) -> DriveError {
    DriveError::Http(error.to_string())
}

/// Endpoints and OAuth client data. Tests point the URLs at a local mock.
#[derive(Debug, Clone)]
pub struct DriveConfig {
    pub client_id: String,
    pub redirect_uri: String,
    pub auth_url: String,
    pub token_url: String,
    pub api_base: String,
    pub upload_base: String,
}

impl DriveConfig {
    /// Google endpoints with a loopback redirect on the local FocusLedger port.
    pub fn google(client_id: impl Into<String>, redirect_port: u16) -> Self {
        Self {
            client_id: client_id.into().trim().to_string(),
            redirect_uri: format!("http://127.0.0.1:{redirect_port}/api/v1/drive/callback"),
            auth_url: GOOGLE_AUTH_URL.to_string(),
            token_url: GOOGLE_TOKEN_URL.to_string(),
            api_base: DRIVE_API_BASE.to_string(),
            upload_base: DRIVE_UPLOAD_BASE.to_string(),
        }
    }

    /// Read the client id from `FOCUSLEDGER_GOOGLE_CLIENT_ID` (set at build time
    /// in release bundles). Returns `None` when Drive is not set up.
    pub fn from_env(redirect_port: u16) -> Option<Self> {
        let client_id = option_env!("FOCUSLEDGER_GOOGLE_CLIENT_ID")
            .map(str::to_string)
            .or_else(|| std::env::var("FOCUSLEDGER_GOOGLE_CLIENT_ID").ok())?;
        if client_id.trim().is_empty() {
            None
        } else {
            Some(Self::google(client_id, redirect_port))
        }
    }

    pub fn validate(&self) -> Result<(), DriveError> {
        if self.client_id.trim().is_empty() {
            return Err(DriveError::NotConfigured);
        }
        let redirect = Url::parse(&self.redirect_uri)?;
        let host = redirect.host_str().unwrap_or("");
        if redirect.scheme() != "http" || (host != "127.0.0.1" && host != "localhost") {
            return Err(DriveError::InvalidConfig(
                "OAuth redirect must be http://127.0.0.1 or http://localhost".to_string(),
            ));
        }
        Ok(())
    }
}

// ----------------------------------------------------------------------
// PKCE and authorization URL
// ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

/// RFC 7636 S256 challenge for a verifier.
pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

impl Pkce {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        let verifier = URL_SAFE_NO_PAD.encode(bytes);
        Self {
            challenge: pkce_challenge(&verifier),
            verifier,
        }
    }
}

/// Build the Google authorization URL. Only the `drive.file` scope is request
/// and the redirect must be loopback.
pub fn build_auth_url(
    config: &DriveConfig,
    state: &str,
    pkce: &Pkce,
) -> Result<String, DriveError> {
    config.validate()?;
    if state.trim().is_empty() {
        return Err(DriveError::InvalidConfig(
            "OAuth state must not be empty".to_string(),
        ));
    }
    let mut url = Url::parse(&config.auth_url)?;
    url.query_pairs_mut()
        .append_pair("client_id", &config.client_id)
        .append_pair("redirect_uri", &config.redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", DRIVE_SCOPE)
        .append_pair("code_challenge", &pkce.challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state)
        .append_pair("access_type", "offline")
        .append_pair("prompt", "consent")
        .append_pair("include_granted_scopes", "true");
    Ok(url.to_string())
}

// ----------------------------------------------------------------------
// Tokens
// ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSet {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    pub expires_at_utc_ms: i64,
    #[serde(default)]
    pub scope: Option<String>,
}

impl TokenSet {
    /// Refresh one minute before Google's stated expiry.
    pub fn is_expired(&self, now_utc_ms: i64) -> bool {
        now_utc_ms + 60_000 >= self.expires_at_utc_ms
    }
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

async fn token_request(
    client: &reqwest::Client,
    config: &DriveConfig,
    form: &[(&str, &str)],
    previous_refresh: Option<&str>,
    now_utc_ms: i64,
) -> Result<TokenSet, DriveError> {
    let response = client
        .post(&config.token_url)
        .form(form)
        .send()
        .await
        .map_err(http_error)?;
    let status = response.status();
    let text = response.text().await.map_err(http_error)?;
    let parsed: TokenResponse = serde_json::from_str(&text).map_err(|_| {
        if status.is_success() {
            DriveError::OAuth("token endpoint returned an unexpected body".to_string())
        } else {
            DriveError::Api {
                status: status.as_u16(),
                message: "token endpoint request failed".to_string(),
            }
        }
    })?;
    if let Some(error) = parsed.error {
        let detail = parsed.error_description.unwrap_or_default();
        return Err(DriveError::OAuth(
            format!("{error}: {detail}")
                .trim_end_matches(": ")
                .to_string(),
        ));
    }
    if !status.is_success() {
        return Err(DriveError::Api {
            status: status.as_u16(),
            message: truncate(text),
        });
    }
    if parsed.access_token.is_empty() {
        return Err(DriveError::OAuth(
            "token endpoint returned no access token".to_string(),
        ));
    }
    let expires_in = parsed.expires_in.unwrap_or(3600).max(0);
    Ok(TokenSet {
        access_token: parsed.access_token,
        refresh_token: parsed
            .refresh_token
            .or_else(|| previous_refresh.map(str::to_string)),
        expires_at_utc_ms: now_utc_ms + expires_in * 1000,
        scope: parsed.scope,
    })
}

/// Exchange an authorization code (plus PKCE verifier) for tokens.
pub async fn exchange_code(
    client: &reqwest::Client,
    config: &DriveConfig,
    code: &str,
    pkce: &Pkce,
    now_utc_ms: i64,
) -> Result<TokenSet, DriveError> {
    config.validate()?;
    if code.trim().is_empty() {
        return Err(DriveError::OAuth("authorization code is empty".to_string()));
    }
    token_request(
        client,
        config,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", &config.client_id),
            ("redirect_uri", &config.redirect_uri),
            ("code_verifier", &pkce.verifier),
        ],
        None,
        now_utc_ms,
    )
    .await
}

/// Refresh an access token. Keeps the existing refresh token if Google does
/// not send a new one.
pub async fn refresh_token(
    client: &reqwest::Client,
    config: &DriveConfig,
    refresh_token: &str,
    now_utc_ms: i64,
) -> Result<TokenSet, DriveError> {
    config.validate()?;
    if refresh_token.trim().is_empty() {
        return Err(DriveError::OAuth("refresh token is empty".to_string()));
    }
    token_request(
        client,
        config,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", &config.client_id),
        ],
        Some(refresh_token),
        now_utc_ms,
    )
    .await
}

/// Owner-only token file in the app-data directory.
#[derive(Debug, Clone)]
pub struct TokenStore {
    path: PathBuf,
}

impl TokenStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Option<TokenSet> {
        let text = std::fs::read_to_string(&self.path).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, token: &TokenSet) -> Result<(), DriveError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(token)
            .map_err(|error| DriveError::InvalidConfig(error.to_string()))?;
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o600)
                .open(&self.path)?;
            file.write_all(text.as_bytes())?;
        }
        #[cfg(not(unix))]
        {
            std::fs::write(&self.path, text)?;
        }
        Ok(())
    }

    pub fn clear(&self) -> Result<(), DriveError> {
        if self.path.exists() {
            std::fs::remove_file(&self.path)?;
        }
        Ok(())
    }
}

/// Load a token from the store, refreshing it when it is expired.
pub async fn ensure_fresh_token(
    client: &reqwest::Client,
    config: &DriveConfig,
    store: &TokenStore,
    now_utc_ms: i64,
) -> Result<TokenSet, DriveError> {
    let token = store.load().ok_or(DriveError::NotConfigured)?;
    if !token.is_expired(now_utc_ms) {
        return Ok(token);
    }
    let refresh = token.refresh_token.as_deref().ok_or_else(|| {
        DriveError::OAuth("token expired and no refresh token is stored".to_string())
    })?;
    let fresh = refresh_token(client, config, refresh, now_utc_ms).await?;
    store.save(&fresh)?;
    Ok(fresh)
}

// ----------------------------------------------------------------------
// Drive REST helpers
// ----------------------------------------------------------------------

fn api_url(base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

fn escape_query(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\'', "\\'")
}

fn truncate(text: String) -> String {
    text.chars().take(300).collect()
}

async fn check_status(response: reqwest::Response) -> Result<reqwest::Response, DriveError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let message = response.text().await.unwrap_or_default();
    Err(DriveError::Api {
        status: status.as_u16(),
        message: truncate(message),
    })
}

#[derive(Debug, Clone, Deserialize)]
struct DriveFile {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default, rename = "mimeType")]
    mime_type: String,
}

async fn list_children(
    client: &reqwest::Client,
    config: &DriveConfig,
    token: &str,
    parent: &str,
    extra_query: Option<&str>,
) -> Result<Vec<DriveFile>, DriveError> {
    let mut query = format!("'{}' in parents and trashed = false", escape_query(parent));
    if let Some(extra) = extra_query {
        query.push_str(" and ");
        query.push_str(extra);
    }
    let mut files = Vec::new();
    let mut page_token: Option<String> = None;
    loop {
        let mut url = Url::parse(&api_url(&config.api_base, "files"))?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs
                .append_pair("q", &query)
                .append_pair("fields", "nextPageToken,files(id,name,mimeType)")
                .append_pair("pageSize", "1000")
                .append_pair("spaces", "drive");
            if let Some(token) = &page_token {
                pairs.append_pair("pageToken", token);
            }
        }
        let response = client
            .get(url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(http_error)?;
        let value: Value = check_status(response)
            .await?
            .json()
            .await
            .map_err(http_error)?;
        let Some(items) = value.get("files").and_then(Value::as_array) else {
            break;
        };
        for item in items {
            let Ok(file) = serde_json::from_value::<DriveFile>(item.clone()) else {
                continue;
            };
            files.push(file);
        }
        page_token = value
            .get("nextPageToken")
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|token| !token.is_empty());
        if page_token.is_none() {
            break;
        }
    }
    Ok(files)
}

async fn find_folder(
    client: &reqwest::Client,
    config: &DriveConfig,
    token: &str,
    parent: &str,
    name: &str,
) -> Result<Option<String>, DriveError> {
    let extra = format!(
        "name = '{}' and mimeType = '{}'",
        escape_query(name),
        FOLDER_MIME
    );
    let children = list_children(client, config, token, parent, Some(&extra)).await?;
    Ok(children.into_iter().next().map(|file| file.id))
}

async fn create_folder(
    client: &reqwest::Client,
    config: &DriveConfig,
    token: &str,
    parent: &str,
    name: &str,
) -> Result<String, DriveError> {
    let mut url = Url::parse(&api_url(&config.api_base, "files"))?;
    url.query_pairs_mut().append_pair("fields", "id");
    let response = client
        .post(url)
        .bearer_auth(token)
        .json(&json!({ "name": name, "mimeType": FOLDER_MIME, "parents": [parent] }))
        .send()
        .await
        .map_err(http_error)?;
    let value: Value = check_status(response)
        .await?
        .json()
        .await
        .map_err(http_error)?;
    value
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| DriveError::OAuth("Drive did not return a folder id".to_string()))
}

async fn ensure_folder(
    client: &reqwest::Client,
    config: &DriveConfig,
    token: &str,
    parent: &str,
    name: &str,
) -> Result<String, DriveError> {
    match find_folder(client, config, token, parent, name).await? {
        Some(id) => Ok(id),
        None => create_folder(client, config, token, parent, name).await,
    }
}

fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    OsRng.fill_bytes(&mut buffer);
    hex::encode(buffer)
}

fn multipart_body(boundary: &str, metadata: &Value, bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n--{boundary}\r\nContent-Type: text/csv\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

async fn create_csv_file(
    client: &reqwest::Client,
    config: &DriveConfig,
    token: &str,
    day_folder: &str,
    name: &str,
    bytes: &[u8],
) -> Result<String, DriveError> {
    let boundary = format!("focusledger-{}", random_hex(16));
    let mut url = Url::parse(&api_url(&config.upload_base, "files"))?;
    url.query_pairs_mut()
        .append_pair("uploadType", "multipart")
        .append_pair("fields", "id");
    let metadata = json!({ "name": name, "parents": [day_folder], "mimeType": "text/csv" });
    let body = multipart_body(&boundary, &metadata, bytes);
    let response = client
        .post(url)
        .bearer_auth(token)
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/related; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .map_err(http_error)?;
    let value: Value = check_status(response)
        .await?
        .json()
        .await
        .map_err(http_error)?;
    value
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| DriveError::OAuth("Drive did not return a file id".to_string()))
}

async fn update_csv_file(
    client: &reqwest::Client,
    config: &DriveConfig,
    token: &str,
    file_id: &str,
    bytes: &[u8],
) -> Result<(), DriveError> {
    let mut url = Url::parse(&api_url(&config.upload_base, &format!("files/{file_id}")))?;
    url.query_pairs_mut()
        .append_pair("uploadType", "media")
        .append_pair("fields", "id");
    let response = client
        .patch(url)
        .bearer_auth(token)
        .header(reqwest::header::CONTENT_TYPE, "text/csv")
        .body(bytes.to_vec())
        .send()
        .await
        .map_err(http_error)?;
    check_status(response).await.map(|_| ())
}

// ----------------------------------------------------------------------
// Backup, restore
// ----------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadAction {
    Created,
    Updated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadedFile {
    pub name: String,
    pub id: String,
    pub action: UploadAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveBackupSummary {
    pub folder: String,
    pub files: Vec<UploadedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadedBackup {
    pub folder: String,
    pub files: BTreeMap<String, Vec<u8>>,
}

fn validate_date_label(label: &str) -> Result<(), DriveError> {
    let parsed = chrono::NaiveDate::parse_from_str(label, "%Y-%m-%d").map_err(|_| {
        DriveError::InvalidConfig(format!("backup date '{label}' is not YYYY-MM-DD"))
    })?;
    if parsed.format("%Y-%m-%d").to_string() != label {
        return Err(DriveError::InvalidConfig(format!(
            "backup date '{label}' is not zero-padded YYYY-MM-DD"
        )));
    }
    Ok(())
}

/// Upload the four canonical CSVs to `/FocusLedger Backups/<date>/`. Existing
/// files with the same name in that day folder are updated in place.
pub async fn upload_backup(
    client: &reqwest::Client,
    config: &DriveConfig,
    token: &str,
    files: &BTreeMap<String, Vec<u8>>,
    date_label: &str,
) -> Result<DriveBackupSummary, DriveError> {
    config.validate()?;
    validate_date_label(date_label)?;
    let root = ensure_folder(client, config, token, "root", FOLDER_NAME).await?;
    let day = ensure_folder(client, config, token, &root, date_label).await?;
    let existing = list_children(client, config, token, &day, None).await?;
    let mut uploaded = Vec::new();
    for name in CANONICAL_FILES {
        let Some(bytes) = files.get(name) else {
            continue;
        };
        let current = existing.iter().find(|file| file.name == name);
        match current {
            Some(file) => {
                update_csv_file(client, config, token, &file.id, bytes).await?;
                uploaded.push(UploadedFile {
                    name: name.to_string(),
                    id: file.id.clone(),
                    action: UploadAction::Updated,
                });
            }
            None => {
                let id = create_csv_file(client, config, token, &day, name, bytes).await?;
                uploaded.push(UploadedFile {
                    name: name.to_string(),
                    id,
                    action: UploadAction::Created,
                });
            }
        }
    }
    Ok(DriveBackupSummary {
        folder: format!("{FOLDER_NAME}/{date_label}"),
        files: uploaded,
    })
}

/// Export the database and upload it as today's Drive backup.
pub async fn backup_database(
    db: &Db,
    client: &reqwest::Client,
    config: &DriveConfig,
    token: &str,
    date_label: &str,
) -> Result<DriveBackupSummary, DriveError> {
    let files = export_bundle(db)?;
    upload_backup(client, config, token, &files, date_label).await
}

async fn download_file(
    client: &reqwest::Client,
    config: &DriveConfig,
    token: &str,
    file_id: &str,
) -> Result<Vec<u8>, DriveError> {
    let mut url = Url::parse(&api_url(&config.api_base, &format!("files/{file_id}")))?;
    url.query_pairs_mut().append_pair("alt", "media");
    let response = client
        .get(url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(http_error)?;
    let bytes = check_status(response)
        .await?
        .bytes()
        .await
        .map_err(http_error)?;
    Ok(bytes.to_vec())
}

/// Find the newest `/FocusLedger Backups/YYYY-MM-DD/` folder and download its
/// canonical CSV files. Only files created by FocusLedger are visible to it.
pub async fn download_backup(
    client: &reqwest::Client,
    config: &DriveConfig,
    token: &str,
) -> Result<DownloadedBackup, DriveError> {
    config.validate()?;
    let Some(root) = find_folder(client, config, token, "root", FOLDER_NAME).await? else {
        return Err(DriveError::NoBackup);
    };
    let children = list_children(client, config, token, &root, None).await?;
    let mut days: Vec<DriveFile> = children
        .into_iter()
        .filter(|file| file.mime_type == FOLDER_MIME && validate_date_label(&file.name).is_ok())
        .collect();
    days.sort_by(|a, b| b.name.cmp(&a.name));
    for day in days {
        let files_in_day = list_children(client, config, token, &day.id, None).await?;
        let mut files = BTreeMap::new();
        for file in files_in_day {
            if file.mime_type != "text/csv" || !CANONICAL_FILES.contains(&file.name.as_str()) {
                continue;
            }
            let bytes = download_file(client, config, token, &file.id).await?;
            files.insert(file.name, bytes);
        }
        if !files.is_empty() {
            return Ok(DownloadedBackup {
                folder: format!("{FOLDER_NAME}/{}", day.name),
                files,
            });
        }
    }
    Err(DriveError::NoBackup)
}

/// Download the newest Drive backup, validate it fully, then Smart Merge it
/// into the local database. Invalid data never writes to SQLite.
pub async fn restore_from_drive(
    db: &Db,
    client: &reqwest::Client,
    config: &DriveConfig,
    token: &str,
    now_utc_ms: i64,
) -> Result<(DownloadedBackup, ImportReport), DriveError> {
    let backup = download_backup(client, config, token).await?;
    let bundle = parse_bundle(&backup.files)?;
    let options = ImportOptions {
        mode: ImportMode::SmartMerge,
        snapshot_dir: None,
        now_utc_ms,
        tz_offset_seconds: None,
    };
    let report = import_bundle(db, &bundle, &options)?;
    Ok((backup, report))
}

/// Build the reqwest client used for Drive calls (short timeouts, no cookies).
pub fn http_client() -> Result<reqwest::Client, DriveError> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(format!("FocusLedger/{} drive", crate::VERSION))
        .build()
        .map_err(http_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    use axum::extract::{Path as AxumPath, RawQuery, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, patch, post};
    use axum::Router;
    use std::sync::{Arc, Mutex};
    use tempfile::tempdir;

    #[derive(Clone)]
    struct MockFile {
        id: String,
        name: String,
        mime: String,
        parent: String,
        content: Vec<u8>,
    }

    #[derive(Default)]
    struct MockState {
        files: Vec<MockFile>,
        next_id: usize,
        challenge: Option<String>,
        valid_tokens: Vec<String>,
        refresh_tokens: Vec<String>,
        token_requests: Vec<String>,
        denied_auth: usize,
    }

    type Shared = Arc<Mutex<MockState>>;

    fn query_value(query: &str, key: &str) -> Option<String> {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    }

    fn extract_parent(q: &str) -> Option<String> {
        let idx = q.find("' in parents")?;
        let before = &q[..idx];
        let start = before.rfind('\'')?;
        Some(before[start + 1..].to_string())
    }

    fn extract_name(q: &str) -> Option<String> {
        let marker = "name = '";
        let idx = q.find(marker)?;
        let rest = &q[idx + marker.len()..];
        let end = rest.find('\'')?;
        Some(rest[..end].to_string())
    }

    fn authorize(state: &Shared, headers: &HeaderMap) -> Result<(), Response> {
        let header = headers
            .get(reqwest::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let token = header.strip_prefix("Bearer ").unwrap_or("");
        let allowed = state
            .lock()
            .unwrap()
            .valid_tokens
            .iter()
            .any(|t| t == token);
        if allowed {
            Ok(())
        } else {
            state.lock().unwrap().denied_auth += 1;
            Err((StatusCode::UNAUTHORIZED, "{\"error\":\"bad token\"}").into_response())
        }
    }

    async fn mock_token(State(state): State<Shared>, body: Bytes) -> Response {
        let text = String::from_utf8_lossy(&body).to_string();
        let grant = query_value(&text, "grant_type").unwrap_or_default();
        state.lock().unwrap().token_requests.push(grant.clone());
        match grant.as_str() {
            "authorization_code" => {
                let code = query_value(&text, "code").unwrap_or_default();
                let verifier = query_value(&text, "code_verifier").unwrap_or_default();
                let redirect = query_value(&text, "redirect_uri").unwrap_or_default();
                let mut guard = state.lock().unwrap();
                let challenge_ok = guard
                    .challenge
                    .as_deref()
                    .map(|expected| pkce_challenge(&verifier) == expected)
                    .unwrap_or(false);
                if code != "test-code" || !challenge_ok || !redirect.starts_with("http://127.0.0.1")
                {
                    return (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({"error": "invalid_grant", "error_description": "PKCE or code mismatch"})),
                    )
                        .into_response();
                }
                guard.valid_tokens.push("access-1".into());
                guard.refresh_tokens.push("refresh-1".into());
                axum::Json(json!({
                    "access_token": "access-1",
                    "refresh_token": "refresh-1",
                    "expires_in": 3600,
                    "scope": DRIVE_SCOPE,
                    "token_type": "Bearer"
                }))
                .into_response()
            }
            "refresh_token" => {
                let refresh = query_value(&text, "refresh_token").unwrap_or_default();
                let mut guard = state.lock().unwrap();
                if !guard.refresh_tokens.iter().any(|t| t == &refresh) {
                    return (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({"error": "invalid_grant"})),
                    )
                        .into_response();
                }
                guard.valid_tokens.push("access-2".into());
                axum::Json(json!({
                    "access_token": "access-2",
                    "expires_in": 3600,
                    "scope": DRIVE_SCOPE
                }))
                .into_response()
            }
            _ => (
                StatusCode::BAD_REQUEST,
                "{\"error\":\"unsupported_grant_type\"}",
            )
                .into_response(),
        }
    }

    async fn mock_create(State(state): State<Shared>, headers: HeaderMap, body: Bytes) -> Response {
        if let Err(response) = authorize(&state, &headers) {
            return response;
        }
        let Ok(metadata) = serde_json::from_slice::<Value>(&body) else {
            return (StatusCode::BAD_REQUEST, "bad json").into_response();
        };
        let mut guard = state.lock().unwrap();
        guard.next_id += 1;
        let id = format!("f{}", guard.next_id);
        let parent = metadata["parents"][0]
            .as_str()
            .unwrap_or("root")
            .to_string();
        guard.files.push(MockFile {
            id: id.clone(),
            name: metadata["name"].as_str().unwrap_or("").to_string(),
            mime: metadata["mimeType"].as_str().unwrap_or("").to_string(),
            parent,
            content: Vec::new(),
        });
        axum::Json(json!({ "id": id })).into_response()
    }

    async fn mock_list(
        State(state): State<Shared>,
        headers: HeaderMap,
        RawQuery(raw): RawQuery,
    ) -> Response {
        if let Err(response) = authorize(&state, &headers) {
            return response;
        }
        let raw = raw.unwrap_or_default();
        let q = query_value(&raw, "q").unwrap_or_default();
        let parent = extract_parent(&q).unwrap_or_default();
        let name = extract_name(&q);
        let folder_only = q.contains(FOLDER_MIME);
        let guard = state.lock().unwrap();
        let files: Vec<Value> = guard
            .files
            .iter()
            .filter(|file| file.parent == parent)
            .filter(|file| !folder_only || file.mime == FOLDER_MIME)
            .filter(|file| name.as_deref().map(|n| file.name == n).unwrap_or(true))
            .map(|file| json!({"id": file.id, "name": file.name, "mimeType": file.mime}))
            .collect();
        axum::Json(json!({ "files": files })).into_response()
    }

    async fn mock_upload_create(
        State(state): State<Shared>,
        headers: HeaderMap,
        body: Bytes,
    ) -> Response {
        if let Err(response) = authorize(&state, &headers) {
            return response;
        }
        let content_type = headers
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();
        let Some(boundary) = content_type.split("boundary=").nth(1).map(str::to_string) else {
            return (StatusCode::BAD_REQUEST, "missing boundary").into_response();
        };
        let marker = format!("--{boundary}");
        let text_marker = marker.as_bytes();
        let mut parts: Vec<&[u8]> = Vec::new();
        let mut rest = body.as_ref();
        while let Some(pos) = rest
            .windows(text_marker.len())
            .position(|window| window == text_marker)
        {
            let after = &rest[pos + text_marker.len()..];
            if after.starts_with(b"--") {
                break;
            }
            let after = after.strip_prefix(b"\r\n").unwrap_or(after);
            if let Some(next) = after
                .windows(text_marker.len())
                .position(|window| window == text_marker)
            {
                parts.push(&after[..next]);
                rest = &after[next..];
            } else {
                break;
            }
        }
        if parts.len() < 2 {
            return (StatusCode::BAD_REQUEST, "bad multipart body").into_response();
        }
        let meta_part = parts[0];
        let Some(meta_start) = meta_part
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
        else {
            return (StatusCode::BAD_REQUEST, "bad metadata part").into_response();
        };
        let Ok(metadata) = serde_json::from_slice::<Value>(&meta_part[meta_start + 4..]) else {
            return (StatusCode::BAD_REQUEST, "bad metadata json").into_response();
        };
        let content_part = parts[1];
        let Some(content_start) = content_part
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
        else {
            return (StatusCode::BAD_REQUEST, "bad content part").into_response();
        };
        let mut content = content_part[content_start + 4..].to_vec();
        while content.ends_with(b"\r\n") {
            content.truncate(content.len() - 2);
        }
        let mut guard = state.lock().unwrap();
        guard.next_id += 1;
        let id = format!("f{}", guard.next_id);
        let parent = metadata["parents"][0].as_str().unwrap_or("").to_string();
        guard.files.push(MockFile {
            id: id.clone(),
            name: metadata["name"].as_str().unwrap_or("").to_string(),
            mime: metadata["mimeType"].as_str().unwrap_or("").to_string(),
            parent,
            content,
        });
        axum::Json(json!({ "id": id })).into_response()
    }

    async fn mock_upload_update(
        State(state): State<Shared>,
        AxumPath(id): AxumPath<String>,
        headers: HeaderMap,
        body: Bytes,
    ) -> Response {
        if let Err(response) = authorize(&state, &headers) {
            return response;
        }
        let mut guard = state.lock().unwrap();
        let Some(file) = guard.files.iter_mut().find(|file| file.id == id) else {
            return (StatusCode::NOT_FOUND, "no such file").into_response();
        };
        file.content = body.to_vec();
        axum::Json(json!({ "id": id })).into_response()
    }

    async fn mock_download(
        State(state): State<Shared>,
        AxumPath(id): AxumPath<String>,
        headers: HeaderMap,
    ) -> Response {
        if let Err(response) = authorize(&state, &headers) {
            return response;
        }
        let guard = state.lock().unwrap();
        let Some(file) = guard.files.iter().find(|file| file.id == id) else {
            return (StatusCode::NOT_FOUND, "no such file").into_response();
        };
        (
            StatusCode::OK,
            [(reqwest::header::CONTENT_TYPE, "text/csv")],
            file.content.clone(),
        )
            .into_response()
    }

    async fn start_mock() -> (String, Shared, tokio::task::JoinHandle<()>) {
        let state: Shared = Arc::new(Mutex::new(MockState::default()));
        let app = Router::new()
            .route("/token", post(mock_token))
            .route("/drive/v3/files", get(mock_list).post(mock_create))
            .route("/upload/drive/v3/files", post(mock_upload_create))
            .route("/upload/drive/v3/files/{id}", patch(mock_upload_update))
            .route("/drive/v3/files/{id}", get(mock_download))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), state, handle)
    }

    fn mock_config(base: &str) -> DriveConfig {
        DriveConfig {
            client_id: "test-client.apps.googleusercontent.com".to_string(),
            redirect_uri: "http://127.0.0.1:4321/api/v1/drive/callback".to_string(),
            auth_url: format!("{base}/auth"),
            token_url: format!("{base}/token"),
            api_base: format!("{base}/drive/v3"),
            upload_base: format!("{base}/upload/drive/v3"),
        }
    }

    fn fixture_files() -> BTreeMap<String, Vec<u8>> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shared/schemas/fixtures/valid");
        CANONICAL_FILES
            .iter()
            .map(|name| (name.to_string(), std::fs::read(dir.join(name)).unwrap()))
            .collect()
    }

    #[test]
    fn pkce_challenge_matches_rfc7636_vector_and_url_requests_only_drive_file_scope() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let pkce = Pkce::generate();
        assert!(pkce.verifier.len() >= 43);
        assert_eq!(pkce.challenge, pkce_challenge(&pkce.verifier));
        assert_ne!(Pkce::generate().verifier, pkce.verifier);

        let config = DriveConfig::google("client-123.apps.googleusercontent.com", 4321);
        let url = build_auth_url(&config, "state-abc", &pkce).unwrap();
        let parsed = Url::parse(&url).unwrap();
        let params: BTreeMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(parsed.host_str(), Some("accounts.google.com"));
        assert_eq!(params["scope"], DRIVE_SCOPE);
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["code_challenge"], pkce.challenge);
        assert_eq!(params["state"], "state-abc");
        assert_eq!(params["response_type"], "code");
        assert_eq!(params["access_type"], "offline");
        assert_eq!(
            params["redirect_uri"],
            "http://127.0.0.1:4321/api/v1/drive/callback"
        );
        // The scope string contains only drive.file.
        assert!(!params["scope"].contains(' '));

        // Client id embedded in the URL must be URL-encoded properly.
        assert_eq!(params["client_id"], "client-123.apps.googleusercontent.com");
    }

    #[test]
    fn drive_configuration_rejects_public_redirects_and_missing_client_id() {
        let pkce = Pkce::generate();
        let mut config = DriveConfig::google("client", 4321);
        config.redirect_uri = "https://evil.example/callback".to_string();
        assert!(matches!(
            build_auth_url(&config, "s", &pkce),
            Err(DriveError::InvalidConfig(_))
        ));
        let mut config = DriveConfig::google("   ", 4321);
        config.redirect_uri = "http://127.0.0.1:4321/cb".to_string();
        assert!(matches!(
            build_auth_url(&config, "s", &pkce),
            Err(DriveError::NotConfigured)
        ));
        let config = DriveConfig::google("client", 4321);
        assert!(matches!(
            build_auth_url(&config, "", &pkce),
            Err(DriveError::InvalidConfig(_))
        ));
        // Date labels must be exact YYYY-MM-DD so folder names cannot escape.
        assert!(validate_date_label("2026-12-28").is_ok());
        assert!(validate_date_label("../escape").is_err());
        assert!(validate_date_label("2026-1-1").is_err());
    }

    #[test]
    fn token_store_round_trips_and_uses_owner_only_permissions() {
        let dir = tempdir().unwrap();
        let store = TokenStore::new(dir.path().join("drive").join("token.json"));
        assert!(store.load().is_none());
        let token = TokenSet {
            access_token: "access".into(),
            refresh_token: Some("refresh".into()),
            expires_at_utc_ms: 3_600_000,
            scope: Some(DRIVE_SCOPE.into()),
        };
        store.save(&token).unwrap();
        assert_eq!(store.load().unwrap(), token);
        assert!(!token.is_expired(5_000));
        assert!(!token.is_expired(3_539_999));
        assert!(token.is_expired(3_540_000));
        assert!(token.is_expired(3_600_001));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(store.path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        store.clear().unwrap();
        assert!(store.load().is_none());
        store.clear().unwrap();
    }

    #[tokio::test]
    async fn oauth_pkce_exchange_refresh_and_backup_restore_round_trip() {
        let (base, state, handle) = start_mock().await;
        let config = mock_config(&base);
        let client = http_client().unwrap();

        // PKCE exchange: the mock recomputes S256(verifier) and compares it.
        let pkce = Pkce::generate();
        state.lock().unwrap().challenge = Some(pkce.challenge.clone());
        let token = exchange_code(&client, &config, "test-code", &pkce, 1_000)
            .await
            .unwrap();
        assert_eq!(token.access_token, "access-1");
        assert_eq!(token.refresh_token.as_deref(), Some("refresh-1"));
        assert_eq!(token.expires_at_utc_ms, 1_000 + 3_600_000);

        // A wrong code or verifier fails.
        assert!(matches!(
            exchange_code(&client, &config, "wrong", &pkce, 1_000).await,
            Err(DriveError::OAuth(_))
        ));
        let other = Pkce::generate();
        assert!(matches!(
            exchange_code(&client, &config, "test-code", &other, 1_000).await,
            Err(DriveError::OAuth(_))
        ));

        // Backup: creates the folder tree and four CSVs.
        let dir = tempdir().unwrap();
        let store = TokenStore::new(dir.path().join("app").join("drive-token.json"));
        store.save(&token).unwrap();
        let db = Db::open(dir.path().join("app").join("focus.db")).unwrap();
        let files = fixture_files();
        let summary = upload_backup(&client, &config, &token.access_token, &files, "2026-12-28")
            .await
            .unwrap();
        assert_eq!(summary.folder, "FocusLedger Backups/2026-12-28");
        assert_eq!(summary.files.len(), 4);
        assert!(summary
            .files
            .iter()
            .all(|file| file.action == UploadAction::Created));
        {
            let guard = state.lock().unwrap();
            let folders: Vec<_> = guard
                .files
                .iter()
                .filter(|file| file.mime == FOLDER_MIME)
                .map(|file| (file.name.clone(), file.parent.clone()))
                .collect();
            assert!(folders.contains(&("FocusLedger Backups".to_string(), "root".to_string())));
            let root_id = guard
                .files
                .iter()
                .find(|file| file.name == FOLDER_NAME)
                .unwrap()
                .id
                .clone();
            assert!(folders.contains(&("2026-12-28".to_string(), root_id)));
        }

        // Uploading again updates the same four files instead of duplicating them.
        let second = upload_backup(&client, &config, &token.access_token, &files, "2026-12-28")
            .await
            .unwrap();
        assert!(second
            .files
            .iter()
            .all(|file| file.action == UploadAction::Updated));
        assert_eq!(
            state
                .lock()
                .unwrap()
                .files
                .iter()
                .filter(|file| file.mime == "text/csv")
                .count(),
            4
        );

        // Restore downloads the newest day and Smart Merges into a fresh DB.
        let downloaded = download_backup(&client, &config, &token.access_token)
            .await
            .unwrap();
        assert_eq!(downloaded.folder, "FocusLedger Backups/2026-12-28");
        assert_eq!(downloaded.files, files);
        let (_, report) = restore_from_drive(&db, &client, &config, &token.access_token, 555)
            .await
            .unwrap();
        assert_eq!(report.intervals_inserted, 6);
        assert_eq!(report.summaries_written, 2);
        assert!(db.get_site_rule("youtube.com").unwrap().unwrap().locked);
        assert_eq!(db.list_daily_summaries().unwrap().len(), 2);

        // Token refresh keeps the refresh token when Google omits it.
        let refreshed = ensure_fresh_token(&client, &config, &store, token.expires_at_utc_ms + 1)
            .await
            .unwrap();
        assert_eq!(refreshed.access_token, "access-2");
        assert_eq!(refreshed.refresh_token.as_deref(), Some("refresh-1"));
        assert_eq!(store.load().unwrap().access_token, "access-2");
        // A still-valid token is not refreshed.
        let cached = ensure_fresh_token(&client, &config, &store, 2_000)
            .await
            .unwrap();
        assert_eq!(cached.access_token, "access-2");

        // A bad bearer token is rejected by the mock; no data is returned.
        assert!(matches!(
            download_backup(&client, &config, "wrong-token").await,
            Err(DriveError::Api { status: 401, .. })
        ));
        assert!(state.lock().unwrap().denied_auth >= 1);

        // Empty Drive (no backups yet) reports NoBackup, not a panic.
        state.lock().unwrap().files.clear();
        assert!(matches!(
            download_backup(&client, &config, "access-1").await,
            Err(DriveError::NoBackup)
        ));

        // restore_from_drive validates before writing: a corrupt CSV fails.
        {
            let mut guard = state.lock().unwrap();
            guard.files.push(MockFile {
                id: "root-folder".into(),
                name: FOLDER_NAME.into(),
                mime: FOLDER_MIME.into(),
                parent: "root".into(),
                content: vec![],
            });
            guard.files.push(MockFile {
                id: "day".into(),
                name: "2026-12-28".into(),
                mime: FOLDER_MIME.into(),
                parent: "root-folder".into(),
                content: vec![],
            });
            guard.files.push(MockFile {
                id: "bad".into(),
                name: CANONICAL_FILES[0].into(),
                mime: "text/csv".into(),
                parent: "day".into(),
                content: b"wrong,header\r\n1,2\r\n".to_vec(),
            });
        }
        let fresh_db = Db::open(dir.path().join("fresh.db")).unwrap();
        assert!(matches!(
            restore_from_drive(&fresh_db, &client, &config, "access-1", 999).await,
            Err(DriveError::Backup(_))
        ));
        assert!(fresh_db.list_raw_intervals().unwrap().is_empty());

        handle.abort();
    }
}
