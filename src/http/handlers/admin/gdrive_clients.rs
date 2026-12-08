//! `POST /admin/features/backup/gdrive-client`: saves only the Google OAuth
//! client from the Backup wizard and shows the wizard again on the Google
//! Drive step, the rest as filled in, so Connect works before the last step.

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::json;

use super::feature_settings::{Backup, backup_fields, render_backup};
use crate::models::Admin;
use crate::services::activity;
use crate::services::settings::{self, Settings};
use crate::support::setting_inputs;

#[laravel::input]
#[validate(anyone)]
pub struct Client {
    #[serde(default)]
    settings: HashMap<String, String>,
    #[serde(default)]
    clear: HashMap<String, String>,
}

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<Client>,
) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    let (disk, keep, s3, client) = backup_fields();
    let values = setting_inputs::read(&client, &form.settings, &form.clear, false);
    let mut posted = setting_inputs::read(&[disk, keep, s3].concat(), &form.settings, &HashMap::new(), false);
    posted.extend(values.iter().cloned());
    let before = Settings::load().await?;
    let mut changed = before.changed_keys(&values);
    let errors = settings::update(&values).await?.err();
    let status = if errors.is_some() { 422 } else { 200 };
    if errors.is_none() {
        changed.sort();
        let entry = activity::Entry::admin("admin.feature_settings_changed", admin.id)
            .with(json!({ "feature": "backup", "keys": changed }));
        activity::log_admin(&request, admin.id, entry).await;
    }
    let backup = Backup {
        at: Some((2, "gdrive")),
        client_saved: errors.is_none(),
        ..Backup::default()
    };
    render_backup(
        &request,
        status,
        &Settings::load().await?,
        Some(&posted),
        errors.as_ref(),
        backup,
    )
    .await
}
