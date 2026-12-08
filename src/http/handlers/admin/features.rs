//! `/admin/features`: switch optional modules on and off (Go
//! `FeatureController`). Changes apply at once and are logged.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::{Value, json};

use crate::http::middleware::resolve_locale;
use crate::models::Admin;
use crate::services::activity;
use crate::services::settings::{self, FEATURES, Feature, Settings};
use crate::support::{htmx, lang};

pub fn row(feature: &Feature, enabled: bool) -> Value {
    json!({
        "key": feature.key,
        "enabled": enabled,
        "compliance": feature.compliance,
        "has_settings": !feature.settings.is_empty(),
    })
}

/// The groups in registry order, dealt over two masonry columns by their
/// estimated height (app.js redoes it with measured heights).
fn columns(settings: &Settings) -> [Vec<Value>; 2] {
    let mut groups: Vec<(&str, Vec<Value>)> = Vec::new();
    for feature in FEATURES {
        let row = row(feature, settings.feature(feature.key));
        match groups.last_mut() {
            Some((group, rows)) if *group == feature.group => rows.push(row),
            _ => groups.push((feature.group, vec![row])),
        }
    }
    let mut heights = [0usize; 2];
    let mut columns: [Vec<Value>; 2] = Default::default();
    for (index, (key, rows)) in groups.into_iter().enumerate() {
        let column = usize::from(heights[1] < heights[0]);
        heights[column] += 2 + 3 * rows.len();
        columns[column].push(json!({ "key": key, "index": index, "rows": rows }));
    }
    columns
}

pub async fn index(Authenticated(_admin): Authenticated<Admin>) -> laravel::Result<Response> {
    let settings = Settings::load().await?;
    Ok(view("admin.features.index", data! { columns => columns(&settings) }).into_response())
}

#[laravel::input]
#[validate(anyone)]
pub struct Switch {
    enabled: Option<String>,
}

/// Switches one feature: `enabled=true` turns it on, anything else off.
pub async fn update(
    Authenticated(admin): Authenticated<Admin>,
    Params(key): Params<String>,
    session: Session,
    input: ValidRequest<Switch>,
) -> laravel::Result<Response> {
    let Some(feature) = settings::feature_spec(&key) else {
        laravel::abort!(404);
    };
    let (form, request) = input.into_parts();
    let enabled = form.enabled.as_deref() == Some("true");
    if settings::update(&[(feature.switch.to_string(), enabled.to_string())])
        .await?
        .is_err()
    {
        laravel::abort!(422);
    }
    let entry = activity::Entry::admin("admin.feature_toggled", admin.id)
        .with(json!({ "feature": feature.key, "enabled": enabled }));
    activity::log_admin(&request, admin.id, entry).await;

    let message = if enabled {
        "ui.features.enabled"
    } else {
        "ui.features.disabled"
    };
    if !htmx::is_htmx(&request) {
        session.flash("flash.success", message);
        return Ok(Redirect::to("/admin/features").status(303).into_response());
    }
    let locale = resolve_locale(&request).await;
    let response = view("admin.features.row", data! { row => row(feature, enabled) }).into_response();
    Ok(htmx::toast(response, "success", &lang::get(&locale, message)))
}
