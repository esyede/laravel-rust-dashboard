//! `/admin/features/{feature}/settings`: a feature's own settings, in the
//! Features page's modal (a page without JavaScript). Secrets are
//! encrypted, environment fallbacks shown, changes logged by key.

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::json;

use crate::models::Admin;
use crate::services::activity;
use crate::services::settings::{self, Errors, Feature, Settings};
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
    let mut response = view(template, data! { feature => feature.key, fields, gateways }).into_response();
    *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
    Ok(response)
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
    let values = setting_inputs::read(feature.settings, &form.settings, &form.clear, true);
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
