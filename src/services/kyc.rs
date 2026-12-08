//! KYC (PRD M17, Go `KYCService`): members upload a photo of their ID
//! document and a selfie holding it; an admin approves or rejects with a
//! reason. The status is informational only. Files are encrypted at rest in
//! the `kyc` folder of the local disk and only ever served to admins.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use laravel::db::{self, col, values};
use laravel::model::create;
use laravel::storage;
use rand::RngCore;
use serde_json::{Value, json};

use crate::models::{Admin, KycSubmission, User};
use crate::services::notifications::notify;
use crate::services::settings::Settings;

pub const PENDING: &str = "pending";
pub const APPROVED: &str = "approved";
pub const REJECTED: &str = "rejected";

const FOLDER: &str = "kyc";

/// The image types accepted, sniffed from the bytes.
const IMAGE_TYPES: [&str; 3] = ["image/jpeg", "image/png", "image/webp"];

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("kyc.errors.already_active")]
    AlreadyActive,
    #[error("admin.kyc.not_pending")]
    NotPending,
}

/// The largest upload in bytes (`kyc.max_upload_mb`).
pub async fn max_bytes() -> laravel::Result<usize> {
    Ok((Settings::load().await?.int("kyc.max_upload_mb").max(1) as usize) << 20)
}

/// The content type of an upload, or the lang key of its problem.
pub fn sniff(data: &[u8], max: usize) -> Result<&'static str, &'static str> {
    if data.is_empty() {
        return Err("kyc.errors.file_required");
    }
    if data.len() > max {
        return Err("kyc.errors.file_too_large");
    }
    let mime = match data {
        [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => "image/png",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            b'V',
            b'P',
            ..,
        ] => "image/webp",
        _ => return Err("kyc.errors.file_type"),
    };
    debug_assert!(IMAGE_TYPES.contains(&mime));
    Ok(mime)
}

/// The member's newest submission: their current status.
pub async fn latest(user: &User) -> laravel::Result<Option<KycSubmission>> {
    KycSubmission::query()
        .filter(KycSubmission::user_id.eq(user.id))
        .order_by(KycSubmission::id.desc())
        .first()
        .await
}

/// Stores a new pending submission. A pending or approved one blocks
/// another; after a rejection the member may submit again.
pub async fn submit(
    user: &User,
    document: (&[u8], &'static str),
    selfie: (&[u8], &'static str),
) -> laravel::Result<Result<KycSubmission, Error>> {
    if latest(user).await?.is_some_and(|row| row.status != REJECTED) {
        return Ok(Err(Error::AlreadyActive));
    }
    let document_file = store_file(document.0).await?;
    let selfie_file = match store_file(selfie.0).await {
        Ok(name) => name,
        Err(error) => {
            remove_file(&document_file).await;
            return Err(error);
        }
    };
    let user_id = user.id;
    let (document_mime, selfie_mime) = (document.1, selfie.1);
    let (doc, self_) = (document_file.clone(), selfie_file.clone());
    // Checked again under the user row lock: a double submit stores one
    // pending submission, not two.
    let created = db::transaction(async |_| {
        db::table("users")
            .filter(col("id").eq(user_id))
            .lock_for_update()
            .value::<u64>("id")
            .await?;
        let latest: Option<String> = db::table("kyc_submissions")
            .filter(col("user_id").eq(user_id))
            .order_by(col("id").desc())
            .value("status")
            .await?;
        if latest.is_some_and(|status| status != REJECTED) {
            return Ok(None);
        }
        let row = create!(KycSubmission {
            user_id: user_id,
            status: PENDING,
            document_file: doc,
            document_mime: document_mime,
            selfie_file: self_,
            selfie_mime: selfie_mime
        })
        .await?;
        Ok(Some(row))
    })
    .await;
    match created {
        Ok(Some(row)) => Ok(Ok(row)),
        outcome => {
            remove_file(&document_file).await;
            remove_file(&selfie_file).await;
            outcome.map(|_| Err(Error::AlreadyActive))
        }
    }
}

pub async fn approve(admin: &Admin, row: &KycSubmission) -> laravel::Result<Result<(), Error>> {
    review(admin, row, APPROVED, None).await
}

pub async fn reject(admin: &Admin, row: &KycSubmission, reason: &str) -> laravel::Result<Result<(), Error>> {
    review(admin, row, REJECTED, Some(reason)).await
}

/// Claims the review with a conditional update: two admins deciding at once
/// cannot both win, and the member never hears both answers.
async fn review(
    admin: &Admin,
    row: &KycSubmission,
    status: &str,
    reason: Option<&str>,
) -> laravel::Result<Result<(), Error>> {
    if row.status != PENDING {
        return Ok(Err(Error::NotPending));
    }
    let claimed = db::table("kyc_submissions")
        .filter(col("id").eq(row.id) & col("status").eq(PENDING))
        .update(values! {
            status: status,
            reviewed_by: admin.id,
            reviewed_at: laravel::now().timestamp(),
            rejection_reason: reason.map(str::to_string),
            updated_at: laravel::now().timestamp(),
        })
        .await?;
    if claimed == 0 {
        return Ok(Err(Error::NotPending));
    }
    if let Some(user) = User::find(row.user_id).await? {
        notify(
            &user,
            &format!("kyc.{status}"),
            &[("reason", reason.unwrap_or_default().to_string())],
            Some(json!({ "url": "/settings/kyc" })),
        )
        .await;
    }
    Ok(Ok(()))
}

/// A submission's "document" or "selfie", decrypted, with its type.
pub async fn file(row: &KycSubmission, kind: &str) -> laravel::Result<(Vec<u8>, String)> {
    let (name, mime) = match kind {
        "selfie" => (&row.selfie_file, &row.selfie_mime),
        _ => (&row.document_file, &row.document_mime),
    };
    let sealed = storage::get_with_limit(&key(name), 64 << 20).await?;
    let plain = laravel::crypt::decrypt_string(std::str::from_utf8(&sealed)?)?;
    Ok((STANDARD.decode(plain)?, mime.clone()))
}

/// Removes every submission and file of the member (account deletion):
/// the rows would cascade with the user, the files would not.
pub async fn delete_for_user(user: &User) -> laravel::Result<()> {
    let rows = KycSubmission::query()
        .filter(KycSubmission::user_id.eq(user.id))
        .get()
        .await?;
    KycSubmission::query()
        .filter(KycSubmission::user_id.eq(user.id))
        .delete()
        .await?;
    for row in rows {
        remove_file(&row.document_file).await;
        remove_file(&row.selfie_file).await;
    }
    Ok(())
}

/// The member's KYC history for the data export (no images).
pub async fn export_rows(user: &User) -> laravel::Result<Vec<Value>> {
    Ok(KycSubmission::query()
        .filter(KycSubmission::user_id.eq(user.id))
        .order_by(KycSubmission::id.desc())
        .get()
        .await?
        .into_iter()
        .map(|row| {
            json!({
                "status": row.status, "rejection_reason": row.rejection_reason,
                "submitted_at": row.created_at, "reviewed_at": row.reviewed_at,
            })
        })
        .collect())
}

/// A stored file's key; only the base of `name` is kept so a key never
/// leaves its folder.
fn key(name: &str) -> String {
    format!("{FOLDER}/{}", name.rsplit('/').next().unwrap_or_default())
}

async fn store_file(data: &[u8]) -> laravel::Result<String> {
    let sealed = laravel::crypt::encrypt_string(&STANDARD.encode(data))?;
    let mut random = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut random);
    let name = format!("{}.bin", hex::encode(random));
    storage::put(&key(&name), sealed.into_bytes()).await?;
    Ok(name)
}

async fn remove_file(name: &str) {
    if let Err(error) = storage::delete(&key(name)).await {
        tracing::warn!(%error, "remove kyc file");
    }
}

#[cfg(test)]
mod tests {
    use super::sniff;

    #[test]
    fn uploads_are_judged_by_their_bytes() {
        assert_eq!(sniff(b"", 10), Err("kyc.errors.file_required"));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0], 3), Err("kyc.errors.file_too_large"));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0], 10), Ok("image/jpeg"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 ", 100), Ok("image/webp"));
        assert_eq!(sniff(b"%PDF-1.4", 100), Err("kyc.errors.file_type"));
    }
}
