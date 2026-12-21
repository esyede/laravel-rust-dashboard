//! `/teams/{team}/apps`: the applications a team may use. Every member
//! sees the catalog; the owner and admins switch apps on and off for the
//! whole team. Switching one off hides it and keeps its data.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::view::View;
use serde_json::{Value, json};

use crate::models::{Team, User};
use crate::services::applications::{self, APPS};
use crate::services::settings::Settings;
use crate::services::team::{self, Permissions};
use crate::services::{activity, entitlements};

async fn member_team(user: &User, team_id: u64) -> laravel::Result<(Team, String)> {
    match team::membership(user, team_id).await? {
        Some(membership) => Ok(membership),
        None => laravel::abort!(403),
    }
}

pub async fn index(Authenticated(user): Authenticated<User>, Params(team_id): Params<u64>) -> laravel::Result<View> {
    let (team, role) = member_team(&user, team_id).await?;
    let settings = Settings::load().await?;
    let switched_on = applications::switched_on(&team).await?;
    let mut apps: Vec<Value> = Vec::new();
    for app in APPS.iter().filter(|app| applications::offered(&settings, app)) {
        let allowed = entitlements::team_allows(&team, &app.capability()).await?;
        apps.push(json!({
            "key": app.key,
            "name": app.name,
            "icon": app.icon,
            "url": app.url(team.id),
            "allowed": allowed,
            "enabled": allowed && switched_on.iter().any(|key| key == app.key),
        }));
    }
    let manages = Permissions::of(&role).manage_settings;
    let can_upgrade = role == team::ROLE_OWNER && settings.feature("billing");
    Ok(view("apps.catalog", data! { team, apps, manages, can_upgrade }))
}

/// `POST /teams/{team}/apps/{app}`: switches the app on for the team.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params((team_id, key)): Params<(u64, String)>,
    request: Request,
) -> laravel::Result<Redirect> {
    let (team, role) = member_team(&user, team_id).await?;
    let session = request.session()?;
    let page = format!("/teams/{}/apps", team.id);
    if !Permissions::of(&role).manage_settings {
        session.flash("flash.error", "team.forbidden");
        return Ok(Redirect::to(page));
    }
    let Some(app) = applications::available(&team)
        .await?
        .into_iter()
        .find(|app| app.key == key)
    else {
        session.flash("flash.error", "apps.catalog.unavailable");
        return Ok(Redirect::to(page));
    };
    if applications::enable(&team, &user, app).await? {
        let entry = activity::Entry::team("app.enabled", team.id).with(json!({ "app": app.key }));
        activity::log(&request, user.id, entry).await;
    }
    session.flash("flash.success", "apps.catalog.enabled");
    Ok(Redirect::to(app.url(team.id)))
}

/// `DELETE /teams/{team}/apps/{app}`: switches the app off for the team.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params((team_id, key)): Params<(u64, String)>,
    request: Request,
) -> laravel::Result<Response> {
    let (team, role) = member_team(&user, team_id).await?;
    let session = request.session()?;
    let page = format!("/teams/{}/apps", team.id);
    let Some(app) = applications::spec(&key) else {
        laravel::abort!(404);
    };
    if !Permissions::of(&role).manage_settings {
        session.flash("flash.error", "team.forbidden");
        return Ok(crate::support::htmx::location(&request, &page));
    }
    if applications::disable(&team, app).await? {
        let entry = activity::Entry::team("app.disabled", team.id).with(json!({ "app": app.key }));
        activity::log(&request, user.id, entry).await;
    }
    session.flash("flash.success", "apps.catalog.disabled");
    Ok(crate::support::htmx::location(&request, &page))
}
