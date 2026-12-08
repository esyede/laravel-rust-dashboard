//! `GET /admin/kyc/{kyc}/files/{kind}`: a submission's photo, decrypted for
//! the reviewing admin only.

use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::models::{Admin, KycSubmission};
use crate::services::kyc;

pub async fn show(
    Authenticated(_admin): Authenticated<Admin>,
    Params((id, kind)): Params<(u64, String)>,
) -> laravel::Result<Response> {
    let Some(row) = KycSubmission::find(id)
        .await?
        .filter(|_| matches!(kind.as_str(), "document" | "selfie"))
    else {
        laravel::abort!(404);
    };
    let (bytes, mime) = match kyc::file(&row, &kind).await {
        Ok(file) => file,
        Err(error) => {
            tracing::error!(%error, "kyc file");
            laravel::abort!(404);
        }
    };
    Ok(bytes
        .into_response()
        .with_header("Content-Type", mime)
        .with_header("Cache-Control", "no-store")
        .with_header("X-Content-Type-Options", "nosniff")
        .with_header(
            "Content-Disposition",
            format!("inline; filename=\"kyc-{}-{kind}\"", row.id),
        ))
}
