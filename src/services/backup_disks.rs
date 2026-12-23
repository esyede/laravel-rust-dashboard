//! Where backups go: this server's `local` disk, an S3 bucket set in the
//! panel, or the connected Google Drive.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use laravel::config::filesystems::S3Disk;
use laravel::storage;
use laravel::storage::Bytes;
use laravel::stream::{Stream, TryStreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::services::gdrive::Drive;
use crate::services::settings::{self, Settings};

pub enum BackupDisk {
    Storage(storage::Disk),
    Drive(Drive),
}

fn drive_error(error: String) -> laravel::Error {
    laravel::Error::msg(format!("gdrive: {error}"))
}

impl BackupDisk {
    pub async fn put(&self, key: &str, content: Vec<u8>) -> laravel::Result<()> {
        match self {
            BackupDisk::Storage(disk) => disk.put(key, content).await,
            BackupDisk::Drive(drive) => drive.put(key, &content).await.map_err(drive_error),
        }
    }

    pub async fn put_file(&self, key: &str, path: &Path) -> laravel::Result<()> {
        match self {
            BackupDisk::Storage(disk) => disk.write_stream(key, file_chunks(path.to_path_buf())).await,
            BackupDisk::Drive(drive) => drive.put_file(key, path).await.map_err(drive_error),
        }
    }

    /// Copies the file at `key` into `path`; false when it is missing.
    pub async fn download(&self, key: &str, path: &Path) -> laravel::Result<bool> {
        let mut file = tokio::fs::File::create(path).await?;
        match self {
            BackupDisk::Storage(disk) => {
                if disk.missing(key).await? {
                    return Ok(false);
                }
                let mut stream = disk.read_stream(key).await?.stream;
                while let Some(chunk) = stream.try_next().await? {
                    file.write_all(&chunk).await?;
                }
            }
            BackupDisk::Drive(drive) => {
                if !drive.download(key, &mut file).await.map_err(drive_error)? {
                    return Ok(false);
                }
            }
        }
        file.flush().await?;
        Ok(true)
    }

    /// The file at `key`, `None` when it is missing.
    pub async fn get(&self, key: &str) -> laravel::Result<Option<Vec<u8>>> {
        match self {
            BackupDisk::Storage(disk) => {
                if disk.missing(key).await? {
                    return Ok(None);
                }
                Ok(Some(disk.get_with_limit(key, u64::MAX).await?.to_vec()))
            }
            BackupDisk::Drive(drive) => drive.get(key).await.map_err(drive_error),
        }
    }

    pub async fn exists(&self, key: &str) -> laravel::Result<bool> {
        match self {
            BackupDisk::Storage(disk) => disk.exists(key).await,
            BackupDisk::Drive(drive) => drive.exists(key).await.map_err(drive_error),
        }
    }

    pub async fn delete(&self, key: &str) -> laravel::Result<()> {
        match self {
            BackupDisk::Storage(disk) => disk.delete(key).await,
            BackupDisk::Drive(drive) => drive.delete(key).await.map_err(drive_error),
        }
    }

    /// The names and sizes of the files right in `dir` (none when missing);
    /// without `sizes` a storage disk is spared a request per file.
    pub async fn files(&self, dir: &str, sizes: bool) -> laravel::Result<Vec<(String, u64)>> {
        match self {
            BackupDisk::Storage(disk) => {
                let paths: Vec<String> = match disk.files(dir).try_collect().await {
                    Ok(paths) => paths,
                    Err(_) if !disk.directory_exists(dir).await.unwrap_or(true) => return Ok(Vec::new()),
                    Err(error) => return Err(error),
                };
                let mut out = Vec::new();
                for path in paths {
                    let name = path.rsplit('/').next().unwrap_or_default().to_string();
                    let size = if sizes {
                        disk.size(&format!("{dir}/{name}")).await.unwrap_or(0)
                    } else {
                        0
                    };
                    out.push((name, size));
                }
                Ok(out)
            }
            BackupDisk::Drive(drive) => drive.files(dir).await.map_err(drive_error),
        }
    }
}

/// A local file read in chunks, never whole.
pub fn file_chunks(path: PathBuf) -> impl Stream<Item = laravel::Result<Bytes>> + Send + 'static {
    laravel::stream::try_stream! {
        let mut file = tokio::fs::File::open(&path).await?;
        let mut buffer = vec![0u8; 256 * 1024];
        loop {
            let read = file.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            yield Bytes::copy_from_slice(&buffer[..read]);
        }
    }
}

/// The chosen backup disk: `local`, `s3` or `gdrive`.
pub fn name(settings: &Settings) -> String {
    settings.string("backup.disk")
}

pub async fn open() -> laravel::Result<BackupDisk> {
    let settings = Settings::load().await?;
    open_named(&name(&settings), &settings)
}

fn open_named(name: &str, settings: &Settings) -> laravel::Result<BackupDisk> {
    match name {
        "s3" => Ok(BackupDisk::Storage(s3_disk(&s3_config(settings, None))?)),
        "gdrive" => Ok(BackupDisk::Drive(Drive::from_settings(settings))),
        _ => Ok(BackupDisk::Storage(storage::disk("local")?)),
    }
}

const S3_KEYS: [(&str, &str); 6] = [
    ("backup.s3_key", "key"),
    ("backup.s3_secret", "secret"),
    ("backup.s3_region", "region"),
    ("backup.s3_bucket", "bucket"),
    ("backup.s3_endpoint", "endpoint"),
    ("backup.s3_path_style", "path_style"),
];

/// The bucket's settings; `over` (the wizard's posted values) wins, an
/// empty secret keeps the saved one and another empty field its
/// environment fallback.
pub fn s3_config(settings: &Settings, over: Option<&[(String, String)]>) -> HashMap<&'static str, String> {
    let mut config = HashMap::new();
    for (setting, key) in S3_KEYS {
        let mut value = settings.string(setting);
        if let Some((_, posted)) = over.and_then(|over| over.iter().find(|(name, _)| name == setting)) {
            let posted = posted.trim();
            if !posted.is_empty() {
                value = posted.to_string();
            } else if key != "secret" {
                value = settings::env_fallback(setting).unwrap_or_default();
            }
        }
        config.insert(key, value);
    }
    let endpoint = config["endpoint"].trim_end_matches('/').to_string();
    config.insert("endpoint", endpoint);
    config
}

pub fn s3_usable(config: &HashMap<&'static str, String>) -> bool {
    ["bucket", "key", "secret"].iter().all(|key| !config[key].is_empty())
}

fn s3_disk(config: &HashMap<&'static str, String>) -> laravel::Result<storage::Disk> {
    let region = Some(config["region"].clone())
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| "us-east-1".into());
    let mut disk =
        S3Disk::new(config["bucket"].clone(), region).credentials(config["key"].clone(), config["secret"].clone());
    if !config["endpoint"].is_empty() {
        disk = disk.endpoint(config["endpoint"].clone());
    }
    if config["path_style"] == "true" {
        disk = disk.path_style();
    }
    storage::build(disk)
}

pub async fn s3_ready() -> laravel::Result<bool> {
    Ok(s3_usable(&s3_config(&Settings::load().await?, None)))
}

/// What a connection test found.
pub enum TestError {
    /// The disk is not set up yet (a lang key's suffix: the disk).
    NotSet,
    Failed(String),
}

/// Writes, finds and deletes a small file on a backup disk.
pub async fn test(disk: &str, s3: Option<&[(String, String)]>) -> laravel::Result<Result<(), TestError>> {
    let settings = Settings::load().await?;
    let target = match disk {
        "s3" => {
            let config = s3_config(&settings, s3);
            if !s3_usable(&config) {
                return Ok(Err(TestError::NotSet));
            }
            BackupDisk::Storage(s3_disk(&config)?)
        }
        "gdrive" => {
            let drive = Drive::from_settings(&settings);
            if !drive.connected() {
                return Ok(Err(TestError::NotSet));
            }
            BackupDisk::Drive(drive)
        }
        _ => open_named("local", &settings)?,
    };
    let key = "backups/.connection-test";
    let content = format!("connection test {}", laravel::now().timestamp());
    if let Err(error) = target.put(key, content.into_bytes()).await {
        return Ok(Err(TestError::Failed(format!("write: {error}"))));
    }
    match target.exists(key).await {
        Ok(true) => {}
        Ok(false) => {
            return Ok(Err(TestError::Failed(
                "the test file was written but cannot be found".into(),
            )));
        }
        Err(error) => return Ok(Err(TestError::Failed(error.to_string()))),
    }
    if let Err(error) = target.delete(key).await {
        return Ok(Err(TestError::Failed(format!("delete: {error}"))));
    }
    Ok(Ok(()))
}
