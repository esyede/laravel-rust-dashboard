//! `/admin/applications/{app}/settings`: an application's own settings
//! (its default limits), in the Applications page's modal or on a page of
//! its own without JavaScript. Changes are logged by key.

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::json;

use crate::models::Admin;
use crate::services::activity;
use crate::services::applications::{self, App};
use crate::services::settings::{self, Errors, Settings};
use crate::support::{htmx, setting_inputs};

fn with_settings(key: &str) -> laravel::Result<&'static App> {
    match applications::spec(key) {
        Some(app) if !app.settings.is_empty() => Ok(app),
        _ => Err(laravel::abort(404)),
    }
}

fn render(
    request: &Request,
    status: u16,
    app: &App,
    settings: &Settings,
    posted: Option<&[(String, String)]>,
    errors: Option<&Errors>,
) -> Response {
    let fields = setting_inputs::inputs(settings, app.settings, posted, errors);
    let template = if htmx::is_htmx(request) {
        "admin.applications.settings_form"
    } else {
        "admin.applications.settings"
    };
    let mut response = view(template, data! { app => app.key, name => app.name, fields }).into_response();
    *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
    response
}

pub async fn show(
    Authenticated(_admin): Authenticated<Admin>,
    Params(key): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let app = with_settings(&key)?;
    Ok(render(&request, 200, app, &Settings::load().await?, None, None))
}

#[laravel::input]
#[validate(anyone)]
pub struct ApplicationSettings {
    #[serde(default)]
    settings: HashMap<String, String>,
}

pub async fn update(
    Authenticated(admin): Authenticated<Admin>,
    Params(key): Params<String>,
    session: Session,
    input: ValidRequest<ApplicationSettings>,
) -> laravel::Result<Response> {
    let app = with_settings(&key)?;
    let (form, request) = input.into_parts();
    let before = Settings::load().await?;
    let values = setting_inputs::read(app.settings, &form.settings, &HashMap::new(), true);
    let mut changed = before.changed_keys(&values);
    if let Err(errors) = settings::update(&values).await? {
        return Ok(render(&request, 422, app, &before, Some(&values), Some(&errors)));
    }
    changed.sort();
    let entry =
        activity::Entry::panel("admin.application_settings_changed").with(json!({ "app": app.key, "keys": changed }));
    activity::log_admin(&request, admin.id, entry).await;
    session.flash("flash.success", "apps.admin.settings_saved");
    Ok(Redirect::to("/admin/applications").status(303).into_response())
}
