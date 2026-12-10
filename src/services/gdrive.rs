//! Google Drive as a backup disk. The app gets a refresh token for the
//! `drive.file` scope through a loopback OAuth client: the admin opens
//! Google's consent screen, then pastes the address Google lands on. Files
//! live in one folder of the account's My Drive, keys mapping to nested
//! folders.

use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use laravel::http::client;
use laravel::stream::TryStreamExt;
use rand::RngCore;
use regex::Regex;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::services::settings::{self, CLEAR_SECRET, Settings};

const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
pub const REDIRECT: &str = "http://127.0.0.1";
const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const API_URL: &str = "https://www.googleapis.com/drive/v3";
const UPLOAD_URL: &str = "https://www.googleapis.com/upload/drive/v3";
const FOLDER_MIME: &str = "application/vnd.google-apps.folder";

/// Why connecting failed; each is a lang key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectError {
    NoClient,
    BadUrl,
    Denied,
    State,
    Exchange,
}

impl ConnectError {
    pub fn key(self) -> &'static str {
        match self {
            ConnectError::NoClient => "ui.features.gdrive_client_missing",
            ConnectError::BadUrl => "ui.features.gdrive_url_invalid",
            ConnectError::Denied => "ui.features.gdrive_denied",
            ConnectError::State => "ui.features.gdrive_state_invalid",
            ConnectError::Exchange => "ui.features.gdrive_connect_failed",
        }
    }
}

/// The app's OAuth client: (id, secret).
pub fn oauth_client(settings: &Settings) -> (String, String) {
    (
        settings.string("gdrive.oauth_client_id"),
        settings.string("gdrive.oauth_client_secret"),
    )
}

fn random(bytes: usize) -> String {
    let mut raw = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut raw);
    URL_SAFE_NO_PAD.encode(raw)
}

/// A PKCE pair: (verifier, challenge).
pub fn pkce() -> (String, String) {
    let verifier = random(32);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

pub fn state() -> String {
    random(16)
}

pub fn auth_url(client_id: &str, state: &str, challenge: &str) -> String {
    let query = [
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", REDIRECT),
        ("scope", SCOPE),
        ("state", state),
        ("access_type", "offline"),
        ("prompt", "select_account consent"),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
    ];
    let encoded = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(query)
        .finish();
    format!("{AUTH_URL}?{encoded}")
}

/// The code and state of the address Google redirected to.
pub fn parse_redirect(raw: &str) -> Result<(String, String), ConnectError> {
    let url = url::Url::parse(raw.trim()).map_err(|_| ConnectError::BadUrl)?;
    if url.host_str().is_none_or(str::is_empty) {
        return Err(ConnectError::BadUrl);
    }
    let get = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    if get("error").is_some_and(|value| !value.is_empty()) {
        return Err(ConnectError::Denied);
    }
    match (
        get("code").filter(|v| !v.is_empty()),
        get("state").filter(|v| !v.is_empty()),
    ) {
        (Some(code), Some(state)) => Ok((code, state)),
        _ => Err(ConnectError::BadUrl),
    }
}

static FOLDER_STRIP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").unwrap());

/// The folder made in My Drive: the app name as a slug, then `_backup`.
pub fn folder_name(settings: &Settings) -> String {
    let name = settings.string("app.name").to_lowercase();
    let slug = FOLDER_STRIP.replace_all(&name, "_").trim_matches('_').to_string();
    format!("{}_backup", if slug.is_empty() { "app" } else { &slug })
}

async fn exchange(
    client_id: &str,
    secret: &str,
    code: &str,
    verifier: &str,
) -> laravel::Result<Result<String, String>> {
    let response = client::post(TOKEN_URL)
        .form([
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", client_id),
            ("client_secret", secret),
            ("redirect_uri", REDIRECT),
            ("code_verifier", verifier),
        ])
        .timeout(Duration::from_secs(30))
        .await;
    let response = match response {
        Ok(response) => response,
        Err(error) => return Ok(Err(format!("token exchange: {error}"))),
    };
    if response.status().as_u16() >= 400 {
        return Ok(Err(format!(
            "token exchange: {}: {}",
            response.status(),
            response.text().trim()
        )));
    }
    let body: serde_json::Value = response.json().unwrap_or_default();
    Ok(match body["refresh_token"].as_str().filter(|token| !token.is_empty()) {
        Some(token) => Ok(token.to_string()),
        None => Err("Google sent no refresh token: remove the app under the Google account's third-party access and connect again".into()),
    })
}

/// Trades the code for a refresh token, makes the backup folder and turns
/// backups on to Google Drive. Returns the folder's name.
pub async fn connect(code: &str, verifier: &str) -> laravel::Result<Result<String, ConnectError>> {
    let settings = Settings::load().await?;
    let (id, secret) = oauth_client(&settings);
    if id.is_empty() {
        return Ok(Err(ConnectError::NoClient));
    }
    let refresh = match exchange(&id, &secret, code, verifier).await? {
        Ok(refresh) => refresh,
        Err(error) => {
            tracing::error!("gdrive connect: {error}");
            return Ok(Err(ConnectError::Exchange));
        }
    };
    let drive = Drive {
        client_id: id,
        client_secret: secret,
        refresh_token: refresh.clone(),
        folder_id: String::new(),
        folder_name: folder_name(&settings),
    };
    let folder = match drive.root().await {
        Ok(folder) => folder,
        Err(error) => {
            tracing::error!("gdrive connect: backup folder: {error}");
            return Ok(Err(ConnectError::Exchange));
        }
    };
    // Made now, while nothing else writes: Drive allows two folders of one
    // name, and a backup and a disk test both making it later would split
    // the archives between them.
    let drive = Drive {
        folder_id: folder.clone(),
        ..drive
    };
    if let Err(error) = drive.parent_of("backups/blobs/.keep").await {
        tracing::error!("gdrive connect: backup folders: {error}");
        return Ok(Err(ConnectError::Exchange));
    }
    let saved = settings::update(&[
        ("gdrive.refresh_token".into(), refresh),
        ("gdrive.folder_id".into(), folder),
        ("backup.disk".into(), "gdrive".into()),
        ("features.backup".into(), "true".into()),
    ])
    .await?;
    if let Err(errors) = saved {
        return Err(laravel::Error::msg(format!("gdrive connect: save: {errors:?}")));
    }
    Ok(Ok(drive.folder_name))
}

pub async fn disconnect() -> laravel::Result<()> {
    let saved = settings::update(&[
        ("gdrive.refresh_token".into(), CLEAR_SECRET.into()),
        ("gdrive.folder_id".into(), String::new()),
    ])
    .await?;
    saved.map_err(|errors| laravel::Error::msg(format!("gdrive disconnect: {errors:?}")))
}

// ---------------------------------------------------------------- the disk

/// The access token of the last refresh token, shared by the process.
static TOKEN: Mutex<Option<(String, String, Instant)>> = Mutex::new(None);

#[derive(Deserialize, Default, Clone)]
struct Entry {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default, rename = "mimeType")]
    mime_type: String,
    #[serde(default)]
    size: Option<String>,
}

impl Entry {
    fn is_folder(&self) -> bool {
        self.mime_type == FOLDER_MIME
    }
}

/// A Google Drive error: the message of a failed call.
pub type DriveResult<T> = Result<T, String>;

#[derive(Clone)]
pub struct Drive {
    client_id: String,
    client_secret: String,
    refresh_token: String,
    folder_id: String,
    folder_name: String,
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn segments(key: &str) -> Vec<&str> {
    key.trim_matches('/')
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect()
}

impl Drive {
    pub fn from_settings(settings: &Settings) -> Self {
        let (client_id, client_secret) = oauth_client(settings);
        Drive {
            client_id,
            client_secret,
            refresh_token: settings.string("gdrive.refresh_token"),
            folder_id: settings.string("gdrive.folder_id"),
            folder_name: folder_name(settings),
        }
    }

    pub fn connected(&self) -> bool {
        !self.refresh_token.is_empty()
    }

    async fn access_token(&self, fresh: bool) -> DriveResult<String> {
        if !fresh
            && let Some((refresh, token, expiry)) = TOKEN.lock().unwrap().clone()
            && refresh == self.refresh_token
            && Instant::now() + Duration::from_secs(60) < expiry
        {
            return Ok(token);
        }
        if self.refresh_token.is_empty() {
            return Err("not connected: connect Google Drive in Admin → Features → Backup".into());
        }
        let response = client::post(TOKEN_URL)
            .form([
                ("grant_type", "refresh_token"),
                ("client_id", self.client_id.as_str()),
                ("client_secret", self.client_secret.as_str()),
                ("refresh_token", self.refresh_token.as_str()),
            ])
            .timeout(Duration::from_secs(30))
            .await
            .map_err(|error| format!("token: {error}"))?;
        if response.status().as_u16() >= 400 {
            return Err(format!("token: {}: {}", response.status(), response.text().trim()));
        }
        let body: serde_json::Value = response.json().map_err(|error| format!("token response: {error}"))?;
        let token = body["access_token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or("token response has no access_token")?;
        let expiry = Instant::now() + Duration::from_secs(body["expires_in"].as_u64().unwrap_or(3600));
        *TOKEN.lock().unwrap() = Some((self.refresh_token.clone(), token.to_string(), expiry));
        Ok(token.to_string())
    }

    /// Sends a request with the access token, once more with a fresh token
    /// after a 401.
    async fn send(&self, build: impl Fn() -> client::PendingRequest) -> DriveResult<client::Response> {
        for fresh in [false, true] {
            let token = self.access_token(fresh).await?;
            let response = build()
                .token(&token)
                .timeout(Duration::from_secs(600))
                .await
                .map_err(|error| error.to_string())?;
            if response.status().as_u16() == 401 && !fresh {
                continue;
            }
            if response.status().as_u16() >= 400 {
                return Err(format!("{}: {}", response.status(), response.text().trim()));
            }
            return Ok(response);
        }
        unreachable!()
    }

    async fn list(&self, query: &str) -> DriveResult<Vec<Entry>> {
        let mut out = Vec::new();
        let mut page = String::new();
        loop {
            let mut params = vec![
                ("q", query.to_string()),
                (
                    "fields",
                    "nextPageToken,files(id,name,mimeType,size,modifiedTime)".to_string(),
                ),
                ("pageSize", "1000".to_string()),
                ("supportsAllDrives", "true".to_string()),
            ];
            if !page.is_empty() {
                params.push(("pageToken", page.clone()));
            }
            let response = self
                .send(|| client::get(format!("{API_URL}/files")).query(params.clone()))
                .await?;
            let body: serde_json::Value = response.json().map_err(|error| error.to_string())?;
            let files: Vec<Entry> = serde_json::from_value(body["files"].clone()).unwrap_or_default();
            out.extend(files);
            match body["nextPageToken"].as_str().filter(|token| !token.is_empty()) {
                Some(token) => page = token.to_string(),
                None => return Ok(out),
            }
        }
    }

    async fn children(&self, parent: &str) -> DriveResult<Vec<Entry>> {
        self.list(&format!("{} in parents and trashed = false", quote(parent)))
            .await
    }

    async fn find(&self, parent: &str, name: &str) -> DriveResult<Option<Entry>> {
        let query = format!(
            "{} in parents and name = {} and trashed = false",
            quote(parent),
            quote(name)
        );
        Ok(self.list(&query).await?.into_iter().next())
    }

    async fn mkdir(&self, parent: &str, name: &str) -> DriveResult<Entry> {
        let meta = json!({ "name": name, "mimeType": FOLDER_MIME, "parents": [parent] });
        let response = self
            .send(|| client::post(format!("{API_URL}/files?supportsAllDrives=true")).json(meta.clone()))
            .await?;
        response.json().map_err(|error| error.to_string())
    }

    /// The backup folder: the saved one, else found or made in My Drive.
    pub async fn root(&self) -> DriveResult<String> {
        if !self.folder_id.is_empty() {
            return Ok(self.folder_id.clone());
        }
        if let Some(found) = self.find("root", &self.folder_name).await? {
            return Ok(found.id);
        }
        Ok(self.mkdir("root", &self.folder_name).await?.id)
    }

    async fn resolve(&self, key: &str) -> DriveResult<Option<Entry>> {
        let mut parent = self.root().await?;
        let mut entry = None;
        for segment in segments(key) {
            match self.find(&parent, segment).await? {
                Some(found) => {
                    parent = found.id.clone();
                    entry = Some(found);
                }
                None => return Ok(None),
            }
        }
        Ok(entry)
    }

    async fn parent_of(&self, key: &str) -> DriveResult<(String, String)> {
        let mut parent = self.root().await?;
        let parts = segments(key);
        let Some((name, folders)) = parts.split_last() else {
            return Err(format!("bad key {key}"));
        };
        for segment in folders {
            parent = match self.find(&parent, segment).await? {
                Some(found) => found.id,
                None => self.mkdir(&parent, segment).await?.id,
            };
        }
        Ok((parent, name.to_string()))
    }

    /// Writes `path` (a local file) at `key`, replacing what was there.
    pub async fn put_file(&self, key: &str, path: &std::path::Path) -> DriveResult<()> {
        let (parent, name) = self.parent_of(key).await?;
        let old = self.find(&parent, &name).await?;
        let meta = json!({ "name": name, "parents": [parent] });
        let session = self
            .send(|| {
                client::post(format!(
                    "{UPLOAD_URL}/files?uploadType=resumable&supportsAllDrives=true"
                ))
                .json(meta.clone())
            })
            .await?;
        let location = session
            .header("location")
            .ok_or("resumable upload has no session URL")?
            .to_string();
        let file = path.to_string_lossy().to_string();
        let answer = client::put(location)
            .body_file(file, "application/octet-stream")
            .timeout(Duration::from_secs(3600))
            .await
            .map_err(|error| format!("upload: {error}"))?;
        if answer.status().as_u16() >= 400 {
            return Err(format!("upload: {}: {}", answer.status(), answer.text().trim()));
        }
        match old {
            Some(old) => self.delete_id(&old.id).await,
            None => Ok(()),
        }
    }

    /// Writes small content at `key`.
    pub async fn put(&self, key: &str, content: &[u8]) -> DriveResult<()> {
        let (parent, name) = self.parent_of(key).await?;
        let old = self.find(&parent, &name).await?;
        let boundary = format!("b{}", hex::encode(random(12)));
        let meta = json!({ "name": name, "parents": [parent] }).to_string();
        let mut body = Vec::new();
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(content);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let content_type = format!("multipart/related; boundary={boundary}");
        self.send(|| {
            client::post(format!(
                "{UPLOAD_URL}/files?uploadType=multipart&supportsAllDrives=true"
            ))
            .body(body.clone(), content_type.as_str())
        })
        .await?;
        match old {
            Some(old) => self.delete_id(&old.id).await,
            None => Ok(()),
        }
    }

    async fn delete_id(&self, id: &str) -> DriveResult<()> {
        self.send(|| client::delete(format!("{API_URL}/files/{id}?supportsAllDrives=true")))
            .await?;
        Ok(())
    }

    pub async fn get(&self, key: &str) -> DriveResult<Option<Vec<u8>>> {
        let Some(entry) = self.resolve(key).await? else {
            return Ok(None);
        };
        let response = self
            .send(|| client::get(format!("{API_URL}/files/{}?alt=media&supportsAllDrives=true", entry.id)))
            .await?;
        Ok(Some(response.bytes().to_vec()))
    }

    /// Writes the file at `key` into `out` as it arrives; false when it is
    /// missing.
    pub async fn download(&self, key: &str, out: &mut tokio::fs::File) -> DriveResult<bool> {
        let Some(entry) = self.resolve(key).await? else {
            return Ok(false);
        };
        let url = format!("{API_URL}/files/{}?alt=media&supportsAllDrives=true", entry.id);
        for fresh in [false, true] {
            let token = self.access_token(fresh).await?;
            let response = client::get(url.clone())
                .token(&token)
                .stream()
                .await
                .map_err(|error| error.to_string())?;
            let status = response.status().as_u16();
            if status == 401 && !fresh {
                continue;
            }
            if status >= 400 {
                return Err(format!("download {key}: {}", response.status()));
            }
            let mut chunks = response.chunks();
            while let Some(chunk) = chunks.try_next().await.map_err(|error| error.to_string())? {
                out.write_all(&chunk).await.map_err(|error| error.to_string())?;
            }
            return Ok(true);
        }
        unreachable!()
    }

    pub async fn exists(&self, key: &str) -> DriveResult<bool> {
        Ok(self.resolve(key).await?.is_some())
    }

    pub async fn size(&self, key: &str) -> DriveResult<u64> {
        Ok(self
            .resolve(key)
            .await?
            .and_then(|entry| entry.size)
            .and_then(|size| size.parse().ok())
            .unwrap_or(0))
    }

    /// Deletes `key`; a missing one is not a failure.
    pub async fn delete(&self, key: &str) -> DriveResult<()> {
        match self.resolve(key).await? {
            Some(entry) => self.delete_id(&entry.id).await,
            None => Ok(()),
        }
    }

    /// The names of the files right in `dir` (none when it is missing).
    pub async fn files(&self, dir: &str) -> DriveResult<Vec<(String, u64)>> {
        let Some(folder) = self.resolve(dir).await? else {
            return Ok(Vec::new());
        };
        Ok(self
            .children(&folder.id)
            .await?
            .into_iter()
            .filter(|child| !child.is_folder())
            .map(|child| {
                let size = child.size.as_deref().and_then(|size| size.parse().ok()).unwrap_or(0);
                (child.name, size)
            })
            .collect())
    }
}
