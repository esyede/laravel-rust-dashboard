//! `/admin/features/{feature}/settings`: a feature's own settings, in the
//! Features page's modal (a page without JavaScript). Secrets are
//! encrypted, environment fallbacks shown, changes logged by key.

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::json;

use crate::models::Admin;
use crate::services::settings::{self, Errors, Feature, Field, Settings};
use crate::services::{activity, backup_disks, gdrive};
use crate::support::{htmx, setting_inputs};

fn with_settings(key: &str) -> laravel::Result<&'static Feature> {
    match settings::feature_spec(key) {
        Some(feature) if !feature.settings.is_empty() => Ok(feature),
        _ => Err(laravel::abort(404)),
    }
}

async fn render(
    request: &Request,
    status: u16,
    feature: &Feature,
    settings: &Settings,
    posted: Option<&[(String, String)]>,
    errors: Option<&Errors>,
) -> laravel::Result<Response> {
    if feature.key == "backup" {
        return render_backup(request, status, settings, posted, errors, Backup::default()).await;
    }
    let fields = setting_inputs::inputs(settings, feature.settings, posted, errors);
    let gateways = if feature.key == "billing" {
        super::billing_plans::gateway_rows().await?
    } else {
        Vec::new()
    };
    let template = if htmx::is_htmx(request) {
        "admin.features.settings_form"
    } else {
        "admin.features.settings"
    };
    let response = view(
        template,
        data! { feature => feature.key, fields, gateways, form => "admin.features.settings_form" },
    );
    Ok(with_status(response.into_response(), status))
}

fn with_status(mut response: Response, status: u16) -> Response {
    *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
    response
}

/// How the Backup wizard opens when not on its first step with an error.
#[derive(Default)]
pub struct Backup {
    /// The step and disk to show (after a Google Drive action).
    pub at: Option<(u8, &'static str)>,
    pub client_saved: bool,
    pub gdrive_url: String,
    pub gdrive_error: Option<&'static str>,
}

/// The Backup fields: (disk, keep, the S3 bucket's, the Google OAuth
/// client's); the last two show only while their disk is chosen.
pub fn backup_fields() -> (Vec<Field>, Vec<Field>, Vec<Field>, Vec<Field>) {
    let all = settings::feature_spec("backup")
        .map(|feature| feature.settings)
        .unwrap_or_default();
    let pick = |test: &dyn Fn(&str) -> bool| all.iter().filter(|field| test(field.key)).copied().collect::<Vec<_>>();
    (
        pick(&|key| key == "backup.disk"),
        pick(&|key| key == "backup.keep"),
        pick(&|key| key.starts_with("backup.s3_")),
        pick(&|key| key.starts_with("gdrive.")),
    )
}

/// The Backup modal: pick the disk, set it up, test it, then save.
pub async fn render_backup(
    request: &Request,
    status: u16,
    settings: &Settings,
    posted: Option<&[(String, String)]>,
    errors: Option<&Errors>,
    backup: Backup,
) -> laravel::Result<Response> {
    let (disk, keep, s3, client) = backup_fields();
    let mut disk_input = setting_inputs::inputs(settings, &disk, posted, errors).remove(0);
    let failed =
        |fields: &[Field]| errors.is_some_and(|errors| fields.iter().any(|field| errors.contains_key(field.key)));
    let mut step = [
        disk.clone(),
        [s3.clone(), client.clone()].concat(),
        Vec::new(),
        keep.clone(),
    ]
    .iter()
    .position(|fields| failed(fields))
    .map_or(1, |index| index as u8 + 1);
    if let Some((at, chosen)) = backup.at {
        step = at;
        disk_input["value"] = json!(chosen);
    }
    let (client_id, _) = gdrive::oauth_client(settings);
    let template = if htmx::is_htmx(request) {
        "admin.features.backup_form"
    } else {
        "admin.features.settings"
    };
    let response = view(
        template,
        data! {
            feature => "backup",
            form => "admin.features.backup_form",
            step => step,
            disk => disk_input,
            keep => setting_inputs::inputs(settings, &keep, posted, errors),
            s3 => setting_inputs::inputs(settings, &s3, posted, errors),
            s3_ready => backup_disks::s3_ready().await?,
            gdrive => json!({
                "connected": !settings.string("gdrive.refresh_token").is_empty(),
                "folder": gdrive::folder_name(settings),
                "has_client": !client_id.is_empty(),
                "client": setting_inputs::inputs(settings, &client, posted, errors),
                "client_saved": backup.client_saved,
                "url": backup.gdrive_url,
                "error": backup.gdrive_error,
            }),
        },
    );
    Ok(with_status(response.into_response(), status))
}

pub async fn show(
    Authenticated(_admin): Authenticated<Admin>,
    Params(key): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let feature = with_settings(&key)?;
    render(&request, 200, feature, &Settings::load().await?, None, None).await
}

#[laravel::input]
#[validate(anyone)]
pub struct FeatureSettings {
    #[serde(default)]
    settings: HashMap<String, String>,
    #[serde(default)]
    clear: HashMap<String, String>,
}

pub async fn update(
    Authenticated(admin): Authenticated<Admin>,
    Params(key): Params<String>,
    session: Session,
    input: ValidRequest<FeatureSettings>,
) -> laravel::Result<Response> {
    let feature = with_settings(&key)?;
    let (form, request) = input.into_parts();
    let before = Settings::load().await?;
    let mut fields = feature.settings.to_vec();
    if feature.key == "backup" && form.settings.get("backup__disk").map(String::as_str) != Some("s3") {
        // The S3 fields are hidden then; an unposted switch would read as off.
        fields.retain(|field| !field.key.starts_with("backup.s3_"));
    }
    let values = setting_inputs::read(&fields, &form.settings, &form.clear, true);
    let mut changed = before.changed_keys(&values);
    if let Err(errors) = settings::update(&values).await? {
        return render(&request, 422, feature, &before, Some(&values), Some(&errors)).await;
    }
    changed.sort();
    let entry = activity::Entry::admin("admin.feature_settings_changed", admin.id)
        .with(json!({ "feature": feature.key, "keys": changed }));
    activity::log_admin(&request, admin.id, entry).await;
    session.flash("flash.success", "ui.features.settings_saved");
    Ok(Redirect::to("/admin/features").status(303).into_response())
}
