//! `/admin/applications`: offer applications to teams or withdraw them.
//! A withdrawn app disappears from every team at once; its data and the
//! teams' choices are kept for when it is offered again.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::{Value, json};

use crate::http::middleware::resolve_locale;
use crate::models::Admin;
use crate::services::activity;
use crate::services::applications::{self, APPS, App};
use crate::services::settings::{self, Settings};
use crate::support::{htmx, lang};

pub async fn row(app: &App, offered: bool) -> laravel::Result<Value> {
    Ok(json!({
        "key": app.key,
        "name": app.name,
        "icon": app.icon,
        "offered": offered,
        "teams": applications::teams_using(app.key).await?,
        "has_settings": !app.settings.is_empty(),
    }))
}

pub async fn index(Authenticated(_admin): Authenticated<Admin>) -> laravel::Result<Response> {
    let settings = Settings::load().await?;
    let mut rows = Vec::new();
    for app in APPS {
        rows.push(row(app, applications::offered(&settings, app)).await?);
    }
    Ok(view("admin.applications.index", data! { rows }).into_response())
}

#[laravel::input]
#[validate(anyone)]
pub struct Switch {
    enabled: Option<String>,
}

/// Offers one app (`enabled=true`) or withdraws it (anything else).
pub async fn update(
    Authenticated(admin): Authenticated<Admin>,
    Params(key): Params<String>,
    session: Session,
    input: ValidRequest<Switch>,
) -> laravel::Result<Response> {
    let Some(app) = applications::spec(&key) else {
        laravel::abort!(404);
    };
    let (form, request) = input.into_parts();
    let offered = form.enabled.as_deref() == Some("true");
    if settings::update(&[(app.switch.to_string(), offered.to_string())])
        .await?
        .is_err()
    {
        laravel::abort!(422);
    }
    let entry = activity::Entry::panel("admin.application_toggled").with(json!({ "app": app.key, "enabled": offered }));
    activity::log_admin(&request, admin.id, entry).await;

    let message = if offered {
        "apps.admin.offered"
    } else {
        "apps.admin.withdrawn"
    };
    if !htmx::is_htmx(&request) {
        session.flash("flash.success", message);
        return Ok(Redirect::to("/admin/applications").status(303).into_response());
    }
    let locale = resolve_locale(&request).await;
    let response = view("admin.applications.row", data! { row => row(app, offered).await? }).into_response();
    Ok(htmx::toast(response, "success", &lang::get(&locale, message)))
}
