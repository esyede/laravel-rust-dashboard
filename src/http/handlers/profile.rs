//! `GET|PATCH /settings/profile`: name, language and timezone (PRD M5-1).

use laravel::auth::{Auth, Authenticated};
use laravel::model::update;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use laravel::validation::invalid;

use crate::models::User;
use crate::services::settings::Settings;
use crate::services::{accounts, activity, admin_auth, mail};
use crate::support::timezones::{self, TIMEZONES};

#[laravel::input]
#[validate(authenticated)]
pub struct UpdateProfile {
    #[validate(required, max_length(255))]
    name: String,
    #[validate(required, one_of("en", "id"))]
    locale: String,
    #[serde(default)]
    timezone: String,
}

pub async fn edit(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let app_zone = timezones::display_zone("", &Settings::load().await?.string("app.display_timezone"));
    Ok(view(
        "settings.profile",
        data! {
            name => &user.name,
            email => &user.email,
            user_locale => &user.locale,
            timezone => &user.timezone,
            timezones => TIMEZONES,
            app_zone,
            two_factor => user.totp_confirmed_at.is_some(),
        },
    )
    .into_response())
}

pub async fn update(
    Authenticated(mut user): Authenticated<User>,
    session: Session,
    Valid(form): Valid<UpdateProfile>,
) -> laravel::Result<Redirect> {
    let zone = form.timezone.trim();
    if !zone.is_empty() && !TIMEZONES.contains(&zone) {
        invalid!(timezone => "settings.profile.timezone_invalid");
    }
    update!(user {
        name: form.name.trim(),
        locale: &form.locale,
        timezone: zone
    })
    .await?;
    session.put("locale", &form.locale);
    session.flash("flash.success", "settings.profile.updated");
    Ok(Redirect::to("/settings/profile"))
}

#[laravel::input]
#[validate(authenticated)]
pub struct DeleteAccount {
    #[serde(default)]
    confirm: String,
}

/// `DELETE /settings/profile`: typing DELETE confirms (M13, I17).
pub async fn destroy(
    auth_guard: Auth<User>,
    Authenticated(user): Authenticated<User>,
    session: Session,
    input: ValidRequest<DeleteAccount>,
) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    if session.has(admin_auth::IMPERSONATOR_KEY) {
        session.flash("flash.error", "settings.profile.delete_impersonating");
        return Ok(Redirect::to("/settings/profile"));
    }
    if form.confirm != "DELETE" {
        session.flash("flash.error", "settings.profile.delete_confirm_error");
        return Ok(Redirect::to("/settings/profile"));
    }
    let (id, email, locale) = (user.id, user.email.clone(), user.locale.clone());
    if let Err(error) = accounts::delete(user).await? {
        session.flash("flash.error", error.to_string());
        return Ok(Redirect::to("/settings/profile"));
    }
    if let Err(error) = mail::send("account.deleted", &locale, &email, &[]).await {
        tracing::error!(%error, "account deleted mail failed");
    }
    // Signed out first: the account is gone, so the row has no actor.
    auth_guard.logout().await?;
    activity::log_system(&request, activity::Entry::user("user.deleted", id)).await;
    session.flash("flash.success", "settings.profile.deleted");
    Ok(Redirect::to("/login"))
}
