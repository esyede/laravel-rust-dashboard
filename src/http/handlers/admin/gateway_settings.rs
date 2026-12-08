//! `/admin/features/billing/gateways/{gateway}`: a payment gateway's
//! credentials, in the Billing feature's modal (same rules as a feature's
//! settings: secrets encrypted, environment wins, logged by key).

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::json;

use crate::models::Admin;
use crate::services::payment_gateways::Gateway;
use crate::services::settings::{self, Errors, Settings};
use crate::services::{activity, billing};
use crate::support::{htmx, setting_inputs};

pub fn find(name: &str) -> laravel::Result<Gateway> {
    match Gateway::find(name) {
        Some(gateway) if !gateway.settings().is_empty() => Ok(gateway),
        _ => Err(laravel::abort(404)),
    }
}

async fn render(
    request: &Request,
    status: u16,
    gateway: Gateway,
    settings: &Settings,
    posted: Option<&[(String, String)]>,
    errors: Option<&Errors>,
) -> laravel::Result<Response> {
    let fields = setting_inputs::inputs(settings, gateway.settings(), posted, errors);
    let row = json!({ "name": gateway.name(), "label": gateway.label(), "callback": billing::absolute(&gateway.callback_path()) });
    let template = if htmx::is_htmx(request) {
        "admin.features.gateway_form"
    } else {
        "admin.features.gateway"
    };
    let mut response = view(template, data! { gateway => row, fields }).into_response();
    *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
    Ok(response)
}

pub async fn show(
    Authenticated(_admin): Authenticated<Admin>,
    Params(name): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let gateway = find(&name)?;
    render(&request, 200, gateway, &Settings::load().await?, None, None).await
}

#[laravel::input]
#[validate(anyone)]
pub struct GatewaySettings {
    #[serde(default)]
    settings: HashMap<String, String>,
    #[serde(default)]
    clear: HashMap<String, String>,
}

pub async fn update(
    Authenticated(admin): Authenticated<Admin>,
    Params(name): Params<String>,
    session: Session,
    input: ValidRequest<GatewaySettings>,
) -> laravel::Result<Response> {
    let gateway = find(&name)?;
    let (form, request) = input.into_parts();
    let before = Settings::load().await?;
    let values = setting_inputs::read(gateway.settings(), &form.settings, &form.clear, true);
    let mut changed = before.changed_keys(&values);
    if let Err(errors) = settings::update(&values).await? {
        return render(&request, 422, gateway, &before, Some(&values), Some(&errors)).await;
    }
    changed.sort();
    let entry = activity::Entry::admin("admin.feature_settings_changed", admin.id)
        .with(json!({ "feature": "billing", "gateway": gateway.name(), "keys": changed }));
    activity::log_admin(&request, admin.id, entry).await;
    session.flash("flash.success", "ui.features.settings_saved");
    Ok(Redirect::to("/admin/features").status(303).into_response())
}
