//! Re-encrypts what APP_KEY seals after APP_KEY was replaced: secret
//! settings, 2FA secrets and KYC files. It runs beside the live app: a 2FA
//! secret is swapped only if unchanged since read, and a second run catches
//! values written with the old key meanwhile (already rotated ones count as
//! current).

use std::collections::BTreeMap;
use std::time::Duration;

use laravel::crypt::Encrypter;
use laravel::db::{self, Values, col};
use laravel::storage;

use crate::models::Setting;
use crate::services::settings::{self, Kind};

const KYC_FOLDER: &str = "kyc";

pub struct Rotation {
    old: Encrypter,
    new: Encrypter,
    pub dry_run: bool,
    pub batch: u64,
    pub pause: Duration,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Count {
    /// Re-encrypted under the new key (or would be, dry run).
    pub rotated: u64,
    /// Already under the new key.
    pub current: u64,
    /// Readable with neither key: left untouched.
    pub failed: u64,
}

enum Status {
    Rotated(String),
    Current,
    Failed,
}

impl Count {
    fn tally(&mut self, status: &Status) {
        match status {
            Status::Rotated(_) => self.rotated += 1,
            Status::Current => self.current += 1,
            Status::Failed => self.failed += 1,
        }
    }
}

impl Rotation {
    /// `old` is the previous APP_KEY; the new one is the current APP_KEY.
    pub fn new(old: &str) -> Result<Self, String> {
        let app = &laravel::config().app;
        let new = app.key.clone().unwrap_or_default();
        if old == new {
            return Err("the old and the new APP_KEY are the same".into());
        }
        Ok(Self {
            old: Encrypter::new(old, app.cipher).map_err(|error| format!("OLD_APP_KEY: {error}"))?,
            new: Encrypter::new(&new, app.cipher).map_err(|error| format!("APP_KEY: {error}"))?,
            dry_run: false,
            batch: 200,
            pause: Duration::from_millis(20),
        })
    }

    fn rotate(&self, sealed: &str) -> Status {
        match self.old.decrypt_string(sealed) {
            Ok(plain) => match self.new.encrypt_string(&plain) {
                Ok(fresh) => Status::Rotated(fresh),
                Err(_) => Status::Failed,
            },
            Err(_) if self.new.decrypt_string(sealed).is_ok() => Status::Current,
            Err(_) => Status::Failed,
        }
    }

    pub async fn run(&self) -> (BTreeMap<&'static str, Count>, laravel::Result<()>) {
        let mut result = BTreeMap::new();
        if let Err(error) = self.probe().await {
            return (result, Err(error));
        }
        for name in ["settings", "users", "admins", "kyc_files"] {
            let mut count = Count::default();
            let outcome = match name {
                "settings" => self.settings(&mut count).await,
                "kyc_files" => self.kyc_files(&mut count).await,
                table => self.totp(table, &mut count).await,
            };
            result.insert(name, count);
            if let Err(error) = outcome {
                return (result, Err(laravel::Error::msg(format!("{name}: {error}"))));
            }
        }
        (result, Ok(()))
    }

    /// Refuses a wrong OLD_APP_KEY before touching anything: the first
    /// sealed value found must open with one of the two keys.
    async fn probe(&self) -> laravel::Result<()> {
        let mut sample = None;
        for table in ["users", "admins"] {
            sample = db::table(table)
                .filter(!col("totp_secret").is_null() & col("totp_secret").ne(""))
                .order_by("id")
                .limit(1)
                .pluck::<String>("totp_secret")
                .await?
                .into_iter()
                .next();
            if sample.is_some() {
                break;
            }
        }
        if sample.is_none() {
            sample = secret_rows().await?.into_iter().map(|(_, sealed)| sealed).next();
        }
        match sample.map(|sealed| self.rotate(&sealed)) {
            Some(Status::Failed) => Err(laravel::Error::msg("OLD_APP_KEY does not decrypt the stored data")),
            _ => Ok(()),
        }
    }

    async fn settings(&self, count: &mut Count) -> laravel::Result<()> {
        for (id, sealed) in secret_rows().await? {
            let status = self.rotate(&sealed);
            count.tally(&status);
            if let (Status::Rotated(fresh), false) = (status, self.dry_run) {
                swap_setting(id, &sealed, fresh).await?;
            }
        }
        if !self.dry_run {
            crate::services::settings::forget_cache().await;
        }
        Ok(())
    }

    async fn totp(&self, table: &str, count: &mut Count) -> laravel::Result<()> {
        let mut last = 0i64;
        loop {
            let rows: Vec<(i64, String)> = db::table(table)
                .select(["id", "totp_secret"])
                .filter(col("id").gt(last) & !col("totp_secret").is_null() & col("totp_secret").ne(""))
                .order_by("id")
                .limit(self.batch)
                .get()
                .await?;
            for (id, sealed) in &rows {
                let status = self.rotate(sealed);
                count.tally(&status);
                if let (Status::Rotated(fresh), false) = (status, self.dry_run) {
                    db::table(table)
                        .filter(col("id").eq(*id) & col("totp_secret").eq(sealed.as_str()))
                        .update(Values::new().set("totp_secret", fresh))
                        .await?;
                }
            }
            if (rows.len() as u64) < self.batch {
                return Ok(());
            }
            last = rows.last().map_or(last, |(id, _)| *id);
            tokio::time::sleep(self.pause).await;
        }
    }

    async fn kyc_files(&self, count: &mut Count) -> laravel::Result<()> {
        let mut last = 0i64;
        loop {
            let rows: Vec<(i64, String, String)> = db::table("kyc_submissions")
                .select(["id", "document_file", "selfie_file"])
                .filter(col("id").gt(last))
                .order_by("id")
                .limit(self.batch)
                .get()
                .await?;
            for (id, document, selfie) in &rows {
                for name in [document, selfie] {
                    if !name.is_empty() {
                        self.kyc_file(*id, name, count).await?;
                    }
                }
            }
            if (rows.len() as u64) < self.batch {
                return Ok(());
            }
            last = rows.last().map_or(last, |(id, _, _)| *id);
            tokio::time::sleep(self.pause).await;
        }
    }

    async fn kyc_file(&self, id: i64, name: &str, count: &mut Count) -> laravel::Result<()> {
        let base = name.rsplit('/').next().unwrap_or_default();
        let key = format!("{KYC_FOLDER}/{base}");
        if storage::missing(&key).await? {
            // Removed meanwhile (account deleted).
            return Ok(());
        }
        let sealed = storage::get_with_limit(&key, 64 << 20).await?;
        let status = std::str::from_utf8(&sealed).map_or(Status::Failed, |sealed| self.rotate(sealed));
        count.tally(&status);
        if let (Status::Rotated(fresh), false) = (status, self.dry_run) {
            // Its own name per run: two rotations at once must not move
            // each other's temp file.
            let tmp = format!("{KYC_FOLDER}/.{base}.{:016x}.rotate", rand::random::<u64>());
            storage::put(&tmp, fresh.into_bytes()).await?;
            if let Err(error) = storage::move_to(&tmp, &key).await {
                let _ = storage::delete(&tmp).await;
                return Err(error);
            }
            // The submission may have been deleted while the file was
            // rewritten; the rewrite must not bring the file back.
            let still_used = db::table("kyc_submissions")
                .filter(col("id").eq(id) & (col("document_file").eq(name) | col("selfie_file").eq(name)))
                .exists()
                .await?;
            if !still_used {
                storage::delete(&key).await?;
            }
        }
        Ok(())
    }
}

/// Writes `fresh` only if the setting still holds `sealed`: one saved
/// meanwhile is already under the new key and must not be overwritten.
async fn swap_setting(id: u64, sealed: &str, fresh: String) -> laravel::Result<()> {
    db::transaction(async |_| {
        let current = Setting::query()
            .filter(Setting::id.eq(id))
            .lock_for_update()
            .first()
            .await?
            .and_then(|row| row.value);
        if current.as_ref().and_then(|value| value.as_str()) == Some(sealed) {
            db::table("settings")
                .filter(col("id").eq(id))
                .update(Values::new().set("value", serde_json::Value::String(fresh)))
                .await?;
        }
        Ok(())
    })
    .await
}

/// The stored secret settings: (row id, sealed value).
async fn secret_rows() -> laravel::Result<Vec<(u64, String)>> {
    Ok(Setting::query()
        .order_by(Setting::id.asc())
        .get()
        .await?
        .into_iter()
        .filter(|row| settings::spec(&row.key).is_some_and(|field| field.kind == Kind::Secret))
        .filter_map(|row| match row.value {
            Some(serde_json::Value::String(sealed)) if !sealed.is_empty() => Some((row.id, sealed)),
            _ => None,
        })
        .collect())
}
