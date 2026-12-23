//! Backups: a zip of the database plus a manifest, sealed with a key
//! derived from APP_KEY (`backup_crypt`) on the backup disk. Uploads are
//! stored apart, once per content (`backups/blobs/<sha256>`), each archive
//! listing its files in `backups/<archive>.json`; a download opens the
//! archive and puts them back into the zip.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;

use laravel::cache;
use laravel::prelude::*;
use laravel::storage::{self, Bytes};
use laravel::stream::{Stream, TryStreamExt};
use rand::RngCore;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::models::{Banner, News};
use crate::services::backup_crypt::{self, Kind};
use crate::services::backup_db::{self, zip_error};
use crate::services::backup_disks::{self, BackupDisk};
use crate::services::content::{BANNER_FOLDER, NEWS_IMAGE_FOLDER, news_image_names};
use crate::services::settings::Settings;

pub const FOLDER: &str = "backups";
const BLOB_FOLDER: &str = "backups/blobs";
const LOCK: &str = "backup:running";
const LAST: &str = "backup:last";
const FORMAT: u32 = 4;
const MANIFEST: &str = "manifest.json";
const UPLOADS: &str = "uploads/";
const KYC_FOLDER: &str = "kyc";

static ARCHIVE_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^backup-\d{8}-\d{6}\.zip$").unwrap());
static INDEX_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^backup-\d{8}-\d{6}\.json$").unwrap());
static BLOB_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-f0-9]{64}$").unwrap());

/// Runs a started backup before answering instead of in the background
/// (tests).
pub static INLINE: AtomicBool = AtomicBool::new(false);

/// A refused backup action; each is a lang key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Running,
    NotFound,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Error::Running => "admin.backups.running",
            Error::NotFound => "admin.backups.not_found",
        })
    }
}

pub struct Archive {
    pub name: String,
    pub size: u64,
    pub created_at: String,
}

#[derive(Debug, Default)]
pub struct RunResult {
    pub name: String,
    pub size: u64,
    pub uploads: usize,
    pub stored: usize,
    pub missing: usize,
    pub pruned: usize,
}

#[derive(Serialize, Deserialize)]
pub struct Last {
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    format: u32,
    app: String,
    created_at: String,
    database: String,
    #[serde(default)]
    tables: BTreeMap<String, i64>,
    upload_disk: String,
    uploads: usize,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    files: BTreeMap<String, String>,
    #[serde(default, rename = "missing_uploads", skip_serializing_if = "Vec::is_empty")]
    missing: Vec<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct Index {
    #[serde(default)]
    files: BTreeMap<String, String>,
}

fn blob_key(hash: &str) -> String {
    format!("{BLOB_FOLDER}/{hash}")
}

fn index_key(archive: &str) -> String {
    format!("{FOLDER}/{}.json", archive.trim_end_matches(".zip"))
}

fn upload_key(folder: &str, name: &str) -> String {
    format!("{folder}/{}", name.rsplit('/').next().unwrap_or_default())
}

fn valid_upload_key(key: &str) -> bool {
    let Some((folder, name)) = key.split_once('/') else {
        return false;
    };
    [KYC_FOLDER, BANNER_FOLDER, NEWS_IMAGE_FOLDER].contains(&folder)
        && upload_key(folder, name) == key
        && !name.is_empty()
        && name != ".."
}

/// Deletes the uploads no restored row refers to: added after the backup,
/// they belong to rows the restore removed (KYC documents among them must
/// not outlive their rows).
async fn remove_unreferenced_uploads() -> laravel::Result<()> {
    let keep: HashSet<String> = upload_keys().await?.into_iter().collect();
    for folder in [KYC_FOLDER, BANNER_FOLDER, NEWS_IMAGE_FOLDER] {
        let found: Vec<String> = storage::files(folder)?.try_collect().await?;
        for key in found {
            if valid_upload_key(&key) && !keep.contains(&key) {
                storage::delete(&key).await?;
            }
        }
    }
    Ok(())
}

/// A private work folder, removed when dropped.
pub struct WorkDir(PathBuf);

impl WorkDir {
    pub fn new(prefix: &str) -> laravel::Result<Self> {
        let mut random = [0u8; 8];
        rand::thread_rng().fill_bytes(&mut random);
        let path = std::env::temp_dir().join(format!("{prefix}-{}", hex::encode(random)));
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Held in the database whatever CACHE_STORE says: every server and the
/// CLI must see it, or one's cleanup could delete the files of another's
/// run still uploading.
fn locks() -> laravel::Result<cache::Repository> {
    cache::store("database")
}

fn lock() -> laravel::Result<cache::Lock> {
    Ok(locks()?.lock(LOCK, LOCK_TTL.minutes()))
}

/// How long the lock outlives a run that stopped without releasing it.
const LOCK_TTL: i64 = 30;

/// Runs `work` while renewing `lock`: a run longer than the lock's life
/// must not let another take it and clean up the blobs this one uploads.
async fn holding<T>(lock: &cache::Lock, work: impl Future<Output = T>) -> T {
    let mut work = std::pin::pin!(work);
    loop {
        tokio::select! {
            result = &mut work => return result,
            () = tokio::time::sleep(std::time::Duration::from_secs(LOCK_TTL as u64 * 60 / 3)) => {
                match lock.refresh_for(LOCK_TTL.minutes()).await {
                    Ok(true) => {}
                    Ok(false) => tracing::error!("backup lock: lost while running"),
                    Err(error) => tracing::error!("backup lock: {error}"),
                }
            }
        }
    }
}

/// Runs a backup now; `Err(Running)` while another runs.
pub async fn run() -> laravel::Result<Result<RunResult, Error>> {
    let lock = lock()?;
    if !lock.acquire().await? {
        return Ok(Err(Error::Running));
    }
    let result = holding(&lock, run_locked()).await;
    lock.release().await?;
    result.map(Ok)
}

/// Starts a backup in the background.
pub async fn start() -> laravel::Result<Result<(), Error>> {
    let lock = lock()?;
    if !lock.acquire().await? {
        return Ok(Err(Error::Running));
    }
    let owner = lock.owner().to_string();
    let work = async move {
        let lock = match locks() {
            Ok(locks) => locks.restore_lock(LOCK, &owner),
            Err(error) => {
                tracing::error!("backup lock: {error}");
                return;
            }
        };
        if let Err(error) = holding(&lock, run_locked()).await {
            tracing::error!("backup: {error}");
        }
        if let Err(error) = lock.release().await {
            tracing::error!("backup lock: {error}");
        }
    };
    // Boxed: the archive work is a large future, kept off the request's
    // stack. A spawned task keeps the app context (`tokio::spawn` would not).
    let work = Box::pin(work);
    if INLINE.load(Ordering::Relaxed) {
        work.await;
    } else {
        laravel::task::spawn(work);
    }
    Ok(Ok(()))
}

pub async fn running() -> laravel::Result<bool> {
    lock()?.is_locked().await
}

pub async fn last() -> laravel::Result<Option<Last>> {
    Ok(cache::get::<Last>(LAST).await.ok().flatten())
}

async fn run_locked() -> laravel::Result<RunResult> {
    // Boxed here and below: the archive work is a deep future, kept off
    // the caller's stack (debug builds on MySQL overflowed it).
    let started_at = laravel::now().timestamp().as_second();
    // A panic is recorded as a failed backup too.
    let mut work = Box::pin(run_inner());
    let result = std::future::poll_fn(|cx| {
        catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(cx)))
            .unwrap_or_else(|_| Poll::Ready(Err(laravel::Error::msg("the backup panicked"))))
    })
    .await;
    if let Err(error) = record_health(started_at, result.as_ref().ok()).await {
        tracing::error!(%error, "backup health update failed");
        if result.is_ok() {
            return Err(error);
        }
    }
    let last = Last {
        at: laravel::now().strftime("%Y-%m-%d %H:%M:%S").to_string(),
        name: result.as_ref().ok().map(|result| result.name.clone()),
        error: result.as_ref().err().map(ToString::to_string),
    };
    if let Err(error) = cache::put(LAST, &last, 3650.days()).await {
        tracing::error!("backup last: {error}");
    }
    result
}

#[laravel::model::model(table = "backup_health")]
struct BackupHealth {
    id: u64,
    outcome: String,
    success_at: Option<i64>,
    archive: Option<String>,
}

async fn record_health(started_at: i64, result: Option<&RunResult>) -> laravel::Result<()> {
    let outcome = match result {
        Some(result) if result.missing == 0 => {
            laravel::db::table("backup_health")
                .upsert(
                    [laravel::db::values! { id: 1, outcome: "complete", success_at: started_at, archive: &result.name }],
                    ["id"], ["outcome", "success_at", "archive"],
                ).await?;
            return Ok(());
        }
        Some(_) => "incomplete",
        None => "failed",
    };
    laravel::db::table("backup_health")
        .upsert([laravel::db::values! { id: 1, outcome: outcome }], ["id"], ["outcome"])
        .await?;
    Ok(())
}

pub async fn health_issue() -> laravel::Result<Option<&'static str>> {
    let Some(state) = BackupHealth::find(1u64).await? else {
        return Ok(Some("no complete backup has been recorded"));
    };
    match state.outcome.as_str() {
        "failed" => return Ok(Some("the latest backup failed")),
        "incomplete" => return Ok(Some("the latest backup is missing uploads")),
        _ => {}
    }
    let max_age = i64::from(
        laravel::config()
            .section::<crate::config::site::Site>()
            .backup_max_age_hours
            .max(1),
    );
    let cutoff = laravel::now().timestamp().as_second() - max_age * 3600;
    if state.success_at.is_none_or(|at| at < cutoff) {
        return Ok(Some("the latest complete backup is too old"));
    }
    match state.archive {
        Some(name) if has(&name).await? => Ok(None),
        _ => Ok(Some("the latest complete archive is absent from the backup disk")),
    }
}

async fn run_inner() -> laravel::Result<RunResult> {
    let disk = backup_disks::open().await?;
    let work = WorkDir::new("backup")?;
    let mut now = laravel::now();
    let mut name = format!("backup-{}.zip", now.strftime("%Y%m%d-%H%M%S"));
    while disk.exists(&format!("{FOLDER}/{name}")).await? {
        now = now.checked_add(1.second())?;
        name = format!("backup-{}.zip", now.strftime("%Y%m%d-%H%M%S"));
    }
    let zip = work.0.join("archive.zip");
    let mut archive = zip::ZipWriter::new(std::io::BufWriter::new(std::fs::File::create(&zip)?));
    // The upload keys come from the same view of the database as the dump,
    // so the archive lists exactly the files its rows refer to.
    let (tables, keys) = Box::pin(backup_db::snapshot(async || {
        let tables = Box::pin(backup_db::dump(&mut archive)).await?;
        Ok((tables, upload_keys().await?))
    }))
    .await?;
    let (files, missing) = hash_uploads(keys).await?;
    let manifest = Manifest {
        format: FORMAT,
        app: laravel::config().app.name.clone(),
        created_at: now.timestamp().to_string(),
        database: backup_db::driver_name()?.to_string(),
        tables,
        upload_disk: laravel::config().filesystems.default.clone(),
        uploads: files.len(),
        files,
        missing,
    };
    finish_archive(archive, &manifest)?;

    // An index whose archive is missing belongs to a run that stopped
    // part way: its blobs may never have been uploaded.
    let (indexes, archives) = read_indexes(&disk).await?;
    let mut stored: HashSet<String> = indexes
        .iter()
        .filter(|(name, _)| archives.contains(*name))
        .flat_map(|(_, index)| index.files.values().cloned())
        .collect();
    let index = serde_json::to_vec(&Index {
        files: manifest.files.clone(),
    })?;
    disk.put(&index_key(&name), index).await?;

    let outcome = async {
        let sent = Box::pin(store_blobs(&disk, &manifest.files, &mut stored, work.0.join("upload"))).await?;
        let path = work.0.join(&name);
        let (source, sealed, key) = (zip.clone(), path.clone(), backup_crypt::current_key()?);
        laravel::task::spawn_blocking(move || backup_crypt::seal(&source, &sealed, &key)).await??;
        let size = std::fs::metadata(&path)?.len();
        Box::pin(disk.put_file(&format!("{FOLDER}/{name}"), &path)).await?;
        Ok::<_, laravel::Error>((sent, size))
    }
    .await;
    let (sent, size) = match outcome {
        Ok(done) => done,
        Err(error) => {
            collect(&disk).await;
            return Err(error);
        }
    };
    let keep = Settings::load().await?.int("backup.keep");
    let pruned = prune(&disk, keep).await;
    Ok(RunResult {
        name,
        size,
        uploads: manifest.uploads,
        stored: sent,
        missing: manifest.missing.len(),
        pruned,
    })
}

/// The upload keys the database refers to.
async fn upload_keys() -> laravel::Result<Vec<String>> {
    let mut keys = Vec::new();
    let documents: Vec<(String, String)> = laravel::db::table("kyc_submissions")
        .select(["document_file", "selfie_file"])
        .get()
        .await?;
    for (document, selfie) in documents {
        keys.push(upload_key(KYC_FOLDER, &document));
        keys.push(upload_key(KYC_FOLDER, &selfie));
    }
    for image in Banner::query().pluck(Banner::image_file).await? {
        keys.push(upload_key(BANNER_FOLDER, &image));
    }
    for body in News::query().filter(News::format.eq("html")).pluck(News::body).await? {
        for name in news_image_names(&body) {
            keys.push(upload_key(NEWS_IMAGE_FOLDER, name));
        }
    }
    keys.retain(|key| !key.ends_with('/'));
    keys.sort();
    keys.dedup();
    Ok(keys)
}

async fn hash_uploads(keys: Vec<String>) -> laravel::Result<(BTreeMap<String, String>, Vec<String>)> {
    let mut files = BTreeMap::new();
    let mut missing = Vec::new();
    for key in keys {
        if storage::missing(&key).await? {
            missing.push(key);
            continue;
        }
        let mut hasher = Sha256::new();
        let mut stream = storage::read_stream(&key).await?.stream;
        while let Some(chunk) = stream.try_next().await? {
            hasher.update(&chunk);
        }
        files.insert(key, hex::encode(hasher.finalize()));
    }
    Ok((files, missing))
}

async fn store_blobs(
    disk: &BackupDisk,
    files: &BTreeMap<String, String>,
    stored: &mut HashSet<String>,
    copy: PathBuf,
) -> laravel::Result<usize> {
    let mut sent = 0;
    for (key, hash) in files {
        if stored.contains(hash) || disk.exists(&blob_key(hash)).await? {
            stored.insert(hash.clone());
            continue;
        }
        // Through a file, never whole in memory.
        let mut hasher = Sha256::new();
        let mut file = tokio::fs::File::create(&copy).await?;
        let mut stream = storage::read_stream(key).await?.stream;
        while let Some(chunk) = stream.try_next().await? {
            hasher.update(&chunk);
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        if &hex::encode(hasher.finalize()) != hash {
            return Err(laravel::Error::msg(format!(
                "backup upload {key} changed while the backup ran"
            )));
        }
        disk.put_file(&blob_key(hash), &copy).await?;
        stored.insert(hash.clone());
        sent += 1;
    }
    Ok(sent)
}

fn finish_archive<W: Write + std::io::Seek>(
    mut archive: zip::ZipWriter<W>,
    manifest: &Manifest,
) -> laravel::Result<()> {
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    archive.start_file(MANIFEST, options).map_err(zip_error)?;
    let mut text = serde_json::to_string_pretty(manifest)?;
    text.push('\n');
    archive.write_all(text.as_bytes())?;
    archive.finish().map_err(zip_error)?.flush()?;
    Ok(())
}

fn created_at(name: &str) -> String {
    let stamp = &name["backup-".len().."backup-".len() + 15];
    laravel::time::civil::DateTime::strptime("%Y%m%d-%H%M%S", stamp)
        .map(|date| date.strftime("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

/// The archives on the backup disk, newest first.
pub async fn list() -> laravel::Result<Vec<Archive>> {
    list_on(&backup_disks::open().await?).await
}

async fn list_on(disk: &BackupDisk) -> laravel::Result<Vec<Archive>> {
    let mut archives: Vec<Archive> = disk
        .files(FOLDER, true)
        .await?
        .into_iter()
        .filter(|(name, _)| ARCHIVE_NAME.is_match(name))
        .map(|(name, size)| Archive {
            created_at: created_at(&name),
            name,
            size,
        })
        .collect();
    archives.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(archives)
}

async fn prune(disk: &BackupDisk, keep: i64) -> usize {
    let mut pruned = 0;
    if let Ok(archives) = list_on(disk).await
        && keep >= 1
        && archives.len() > keep as usize
    {
        for old in &archives[keep as usize..] {
            match disk.delete(&format!("{FOLDER}/{}", old.name)).await {
                Ok(()) => pruned += 1,
                Err(error) => tracing::error!("prune backup {}: {error}", old.name),
            }
        }
    }
    collect(disk).await;
    pruned
}

async fn read_indexes(disk: &BackupDisk) -> laravel::Result<(HashMap<String, Index>, HashSet<String>)> {
    let mut indexes = HashMap::new();
    let mut archives = HashSet::new();
    for (name, _) in disk.files(FOLDER, false).await? {
        if ARCHIVE_NAME.is_match(&name) {
            archives.insert(name.clone());
        }
        if !INDEX_NAME.is_match(&name) {
            continue;
        }
        let raw = disk.get(&format!("{FOLDER}/{name}")).await?.unwrap_or_default();
        let index: Index =
            serde_json::from_slice(&raw).map_err(|error| laravel::Error::msg(format!("read {name}: {error}")))?;
        indexes.insert(format!("{}.zip", name.trim_end_matches(".json")), index);
    }
    Ok((indexes, archives))
}

/// Deletes the blobs only indexes of removed archives still list, then
/// those indexes.
async fn collect(disk: &BackupDisk) {
    let (indexes, archives) = match read_indexes(disk).await {
        Ok(found) => found,
        Err(error) => {
            tracing::error!("backup cleanup: {error}");
            return;
        }
    };
    let needed: HashSet<&String> = indexes
        .iter()
        .filter(|(name, _)| archives.contains(*name))
        .flat_map(|(_, index)| index.files.values())
        .collect();
    for (name, index) in &indexes {
        if archives.contains(name) {
            continue;
        }
        let mut clean = true;
        for hash in index.files.values() {
            if needed.contains(hash) || !BLOB_NAME.is_match(hash) {
                continue;
            }
            if let Err(error) = disk.delete(&blob_key(hash)).await {
                tracing::error!("backup cleanup {hash}: {error}");
                clean = false;
            }
        }
        if clean && let Err(error) = disk.delete(&index_key(name)).await {
            tracing::error!("backup cleanup {name}: {error}");
        }
    }
}

/// Copies the archive as stored (sealed, or a plain zip from before
/// archives were sealed) into `dir`.
pub async fn fetch(name: &str, dir: &Path) -> laravel::Result<Result<PathBuf, Error>> {
    if !ARCHIVE_NAME.is_match(name) {
        return Ok(Err(Error::NotFound));
    }
    let path = dir.join(name);
    if !backup_disks::open()
        .await?
        .download(&format!("{FOLDER}/{name}"), &path)
        .await?
    {
        return Ok(Err(Error::NotFound));
    }
    Ok(Ok(path))
}

pub async fn has(name: &str) -> laravel::Result<bool> {
    Ok(ARCHIVE_NAME.is_match(name) && backup_disks::open().await?.exists(&format!("{FOLDER}/{name}")).await?)
}

fn read_manifest<R: Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>) -> laravel::Result<Manifest> {
    let mut entry = archive
        .by_name(MANIFEST)
        .map_err(|_| laravel::Error::msg("not a backup archive: no manifest.json"))?;
    let mut raw = String::new();
    entry.read_to_string(&mut raw)?;
    let manifest: Manifest =
        serde_json::from_str(&raw).map_err(|error| laravel::Error::msg(format!("manifest.json: {error}")))?;
    if !(2..=FORMAT).contains(&manifest.format) {
        return Err(laravel::Error::msg(format!(
            "backup format {} is not supported (this version reads 2 to {FORMAT})",
            manifest.format
        )));
    }
    for (key, hash) in &manifest.files {
        if !valid_upload_key(key) || !BLOB_NAME.is_match(hash) {
            return Err(laravel::Error::msg(format!("unexpected file in backup: {key}")));
        }
    }
    Ok(manifest)
}

/// The zip inside the archive at `source`, checked whole before it is
/// returned: opened into `dir` when sealed; a plain zip only when
/// `allow_unencrypted`, as nothing proves it unchanged.
pub fn open(source: &Path, dir: &Path, allow_unencrypted: bool) -> laravel::Result<PathBuf> {
    match backup_crypt::kind(source)? {
        Kind::Sealed => {
            let zip = dir.join("archive.zip");
            backup_crypt::open(source, &zip)?;
            Ok(zip)
        }
        Kind::Zip if allow_unencrypted => Ok(source.to_path_buf()),
        Kind::Zip => Err(laravel::Error::msg(
            "this backup is a plain zip (a download, or made before archives were encrypted): nothing proves it unchanged; pass --allow-unencrypted to restore it anyway",
        )),
        Kind::Unknown => Err(laravel::Error::msg("not a backup archive")),
    }
}

/// Writes the archive with its uploads put back in to `out`: a plain zip
/// that restores anywhere. Decrypting and zipping run on the blocking pool,
/// so a large download does not stall the requests sharing its thread.
pub async fn export(name: &str, out: &Path) -> laravel::Result<Result<(), Error>> {
    let work = WorkDir::new("backup-export")?;
    let stored = match fetch(name, work.path()).await? {
        Ok(stored) => stored,
        Err(error) => return Ok(Err(error)),
    };
    let (dir, out) = (work.path().to_path_buf(), out.to_path_buf());
    let (manifest, mut archive) = laravel::task::spawn_blocking(move || {
        let stored = open(&stored, &dir, true)?;
        let mut source = zip::ZipArchive::new(std::fs::File::open(&stored)?).map_err(zip_error)?;
        let manifest = read_manifest(&mut source)?;
        let mut archive = zip::ZipWriter::new(std::io::BufWriter::new(std::fs::File::create(&out)?));
        for i in 0..source.len() {
            let entry = source.by_index_raw(i).map_err(zip_error)?;
            archive.raw_copy_file(entry).map_err(zip_error)?;
        }
        Ok::<_, laravel::Error>((manifest, archive))
    })
    .await??;
    let disk = backup_disks::open().await?;
    let blob = work.path().join("blob");
    for (key, hash) in manifest.files {
        if !disk.download(&blob_key(&hash), &blob).await? {
            return Err(laravel::Error::msg(format!("export {key}: the stored copy is missing")));
        }
        let blob = blob.clone();
        archive = laravel::task::spawn_blocking(move || {
            let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            archive
                .start_file(format!("{UPLOADS}{key}"), options)
                .map_err(zip_error)?;
            std::io::copy(&mut std::fs::File::open(&blob)?, &mut archive)?;
            Ok::<_, laravel::Error>(archive)
        })
        .await??;
    }
    laravel::task::spawn_blocking(move || {
        archive.finish().map_err(zip_error)?.flush()?;
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(Ok(()))
}

/// The exported archive, built in a work folder and sent in chunks. It
/// runs once the response has started, where the request timeout no longer
/// applies.
pub fn export_stream(name: String) -> impl Stream<Item = laravel::Result<Bytes>> + Send + 'static {
    laravel::stream::try_stream! {
        let work = WorkDir::new("backup-download")?;
        let path = work.path().join(&name);
        if let Err(error) = Box::pin(export(&name, &path)).await? {
            Err::<(), _>(laravel::Error::msg(format!("export {name}: {error}")))?;
        }
        let mut chunks = std::pin::pin!(backup_disks::file_chunks(path));
        while let Some(chunk) = chunks.try_next().await? {
            yield chunk;
        }
        drop(work);
    }
}

pub async fn delete(name: &str) -> laravel::Result<Result<(), Error>> {
    let lock = lock()?;
    if !lock.acquire().await? {
        return Ok(Err(Error::Running));
    }
    let outcome = async {
        let disk = backup_disks::open().await?;
        let key = format!("{FOLDER}/{name}");
        if !ARCHIVE_NAME.is_match(name) || !disk.exists(&key).await? {
            return Ok(Err(Error::NotFound));
        }
        disk.delete(&key).await?;
        collect(&disk).await;
        Ok(Ok(()))
    }
    .await;
    lock.release().await?;
    outcome
}

pub const RESTORE_SESSION_EPOCH: &str = "security.restore_session_epoch";

pub async fn session_epoch() -> laravel::Result<Option<String>> {
    use laravel::db::{self, Driver};
    let value = match db::default_connection()?.driver() {
        Driver::MySql | Driver::MariaDb => {
            db::query!("SELECT value FROM settings WHERE `key` = {RESTORE_SESSION_EPOCH}")
                .use_write_connection()
                .scalar::<serde_json::Value>()
                .await?
        }
        _ => {
            db::query!(r#"SELECT value FROM settings WHERE "key" = {RESTORE_SESSION_EPOCH}"#)
                .use_write_connection()
                .scalar::<serde_json::Value>()
                .await?
        }
    };
    Ok(value.and_then(|value| value.as_str().map(str::to_owned)))
}

pub struct Restored {
    pub created_at: String,
    pub database: String,
    pub tables: BTreeMap<String, i64>,
    pub uploads: usize,
}

/// Replaces the database and the uploads with the archive at `source`,
/// once it opened and authenticated whole (see [`open`]).
pub async fn restore(source: &Path, allow_unencrypted: bool) -> laravel::Result<Result<Restored, Error>> {
    let lock = lock()?;
    if !lock.acquire().await? {
        return Ok(Err(Error::Running));
    }
    let outcome = holding(&lock, Box::pin(restore_locked(source, allow_unencrypted))).await;
    lock.release().await?;
    outcome.map(Ok)
}

async fn restore_locked(source: &Path, allow_unencrypted: bool) -> laravel::Result<Restored> {
    let work = WorkDir::new("restore-open")?;
    let path = open(source, work.path(), allow_unencrypted)?;
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&path)?).map_err(zip_error)?;
    let manifest = read_manifest(&mut archive)?;
    if !manifest.missing.is_empty() {
        return Err(laravel::Error::msg(
            "backup lists missing uploads; restore a complete archive",
        ));
    }
    let carries_uploads = archive
        .file_names()
        .any(|name| name.is_ok_and(|name| name.starts_with(UPLOADS)));
    let from_blobs = !manifest.files.is_empty() && !carries_uploads;
    // Everything the uploads need is fetched and checked before the
    // database is replaced, so a missing or damaged copy stops the restore
    // while nothing has changed yet.
    let mut uploads: Vec<(String, PathBuf)> = Vec::new();
    if from_blobs {
        let disk = backup_disks::open().await?;
        for (n, (key, hash)) in manifest.files.iter().enumerate() {
            let blob = work.path().join(format!("blob-{n}"));
            if !disk.download(&blob_key(hash), &blob).await? {
                let name = backup_disks::name(&Settings::load().await?);
                return Err(laravel::Error::msg(format!(
                    "backup disk \"{name}\" lacks {key} (restore the downloaded zip instead)"
                )));
            }
            uploads.push((key.clone(), blob));
        }
    } else {
        let names: Vec<String> = archive
            .file_names()
            .filter_map(|name| name.ok().map(|name| name.into_owned()))
            .collect();
        for name in names {
            let Some(key) = name.strip_prefix(UPLOADS) else {
                continue;
            };
            if key.is_empty() || key.ends_with('/') {
                continue;
            }
            if !valid_upload_key(key) {
                return Err(laravel::Error::msg(format!("unexpected file in backup: {name}")));
            }
            let path = work.path().join(format!("upload-{}", uploads.len()));
            let mut entry = archive.by_name(&name).map_err(zip_error)?;
            std::io::copy(&mut entry, &mut std::fs::File::create(&path)?)?;
            uploads.push((key.to_string(), path));
        }
    }
    let mut staged = HashSet::new();
    for (key, path) in &uploads {
        if !staged.insert(key.as_str()) {
            return Err(laravel::Error::msg(format!("restore {key}: duplicate upload")));
        }
        let mut hash = Sha256::new();
        let mut chunks = Box::pin(backup_disks::file_chunks(path.clone()));
        while let Some(chunk) = chunks.try_next().await? {
            hash.update(&chunk);
        }
        let staged_hash = hash.finalize();
        if !manifest.files.is_empty() && manifest.files.get(key) != Some(&hex::encode(staged_hash)) {
            return Err(laravel::Error::msg(format!(
                "restore {key}: upload does not match the manifest"
            )));
        }
        if storage::exists(key).await? {
            let mut live = storage::read_stream(key).await?;
            let mut hash = Sha256::new();
            while let Some(chunk) = live.stream.try_next().await? {
                hash.update(&chunk);
            }
            if hash.finalize() != staged_hash {
                return Err(laravel::Error::msg(format!(
                    "restore {key}: upload conflicts with the target; use isolated upload storage"
                )));
            }
        } else {
            storage::write_stream(key, backup_disks::file_chunks(path.clone())).await?;
        }
    }
    if manifest.files.keys().any(|key| !staged.contains(key.as_str())) {
        return Err(laravel::Error::msg("backup is missing uploads listed in its manifest"));
    }
    let tables = backup_db::restore(&mut archive).await?;
    let uploads = uploads.len();
    if let Err(error) = remove_unreferenced_uploads().await {
        tracing::error!(%error, "restore committed; upload cleanup failed");
    }
    cache::flush()
        .await
        .map_err(|error| laravel::Error::msg(format!("database and uploads restored; cache flush failed: {error}")))?;
    Ok(Restored {
        created_at: manifest.created_at,
        database: manifest.database,
        tables,
        uploads,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_keys_stay_in_their_folders() {
        assert!(valid_upload_key("kyc/abc.bin"));
        assert!(valid_upload_key("news-images/0123.png"));
        assert!(!valid_upload_key("kyc/../x"));
        assert!(!valid_upload_key("other/x.png"));
        assert!(!valid_upload_key("kyc/"));
        assert_eq!(created_at("backup-20261208-013000.zip"), "2026-12-08 01:30:00");
    }
}
