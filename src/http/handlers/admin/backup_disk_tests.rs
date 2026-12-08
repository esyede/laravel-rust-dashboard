//! `POST /admin/features/backup/test/{disk}`: tries a backup disk (this
//! server's, the modal's S3 bucket as filled in, or the connected Google
//! Drive); the outcome shows under the button.

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;

use super::feature_settings::backup_fields;
use crate::http::middleware::resolve_locale;
use crate::models::Admin;
use crate::services::backup_disks::{self, TestError};
use crate::support::{lang, setting_inputs};

#[laravel::input]
#[validate(anyone)]
pub struct DiskTest {
    #[serde(default)]
    settings: HashMap<String, String>,
}

pub async fn store(
    Authenticated(_admin): Authenticated<Admin>,
    Params(disk): Params<String>,
    input: ValidRequest<DiskTest>,
) -> laravel::Result<Response> {
    if !["local", "s3", "gdrive"].contains(&disk.as_str()) {
        laravel::abort!(404);
    }
    let (form, request) = input.into_parts();
    let s3 = (disk == "s3").then(|| setting_inputs::read(&backup_fields().2, &form.settings, &HashMap::new(), false));
    let locale = resolve_locale(&request).await;
    let (ok, message) = match backup_disks::test(&disk, s3.as_deref()).await? {
        Ok(()) => (true, lang::get(&locale, &format!("ui.features.backup_test_ok_{disk}"))),
        Err(TestError::NotSet) => (
            false,
            lang::get(&locale, &format!("ui.features.backup_test_not_set_{disk}")),
        ),
        Err(TestError::Failed(reason)) => {
            tracing::warn!("backup {disk} connection test: {reason}");
            (
                false,
                lang::get_with(&locale, "ui.features.backup_test_failed", &[("reason", short(&reason))]),
            )
        }
    };
    Ok(view("components.test_result", data! { ok, message }).into_response())
}

/// An error short enough to show under a test button.
fn short(reason: &str) -> String {
    let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    if reason.chars().count() > 240 {
        return format!("{}…", reason.chars().take(240).collect::<String>());
    }
    reason
}
