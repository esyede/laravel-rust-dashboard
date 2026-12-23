//! `GET|PATCH /settings/profile`: name, language and timezone.

use laravel::auth::{Auth, Authenticated};
use laravel::model::update;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use laravel::validation::invalid;

use crate::models::User;
use crate::services::settings::Settings;
use crate::services::two_factor::{self, Account};
use crate::services::{accounts, activity, admin_auth, kyc, mail, team};
use crate::support::timezones::{self, TIMEZONES};

#[laravel::input]
#[validate(authenticated)]
pub struct UpdateProfile {
    #[validate(required, max_length(255))]
    name: String,
    #[validate(required, one_of(["en", "id"]))]
    locale: String,
    timezone: Option<String>,
}

/// Whether the body names `field` at all: an emptied field reaches the form
/// struct as null, just like one that was left out.
fn sent(request: &Request, field: &str) -> bool {
    let body: &[u8] = request.content().map(|body| body.as_ref()).unwrap_or_default();
    match serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(body) {
        Ok(json) => json.contains_key(field),
        Err(_) => url::form_urlencoded::parse(body).any(|(key, _)| key == field),
    }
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
            joined => user.created_at,
            teams => team::my_teams(&user).await?.len(),
            kyc_status => kyc::latest(&user).await?.map_or_else(|| "none".to_string(), |row| row.status),
        },
    )
    .into_response())
}

pub async fn update(
    Authenticated(mut user): Authenticated<User>,
    session: Session,
    input: ValidRequest<UpdateProfile>,
) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    // Left out: keep the stored zone; sent empty: follow the app's.
    // A locked zone is not the member's to change.
    let locked = Settings::load().await?.bool("app.lock_timezone");
    let zone = (!locked && sent(&request, "timezone"))
        .then(|| form.timezone.as_deref().unwrap_or_default().trim().to_string());
    if let Some(zone) = &zone
        && !zone.is_empty()
        && !TIMEZONES.contains(&zone.as_str())
    {
        invalid!(timezone => "settings.profile.timezone_invalid");
    }
    update!(user {
        name: form.name.trim(),
        locale: &form.locale
    })
    .await?;
    if let Some(zone) = zone {
        update!(user { timezone: zone }).await?;
    }
    session.put("locale", &form.locale);
    session.flash("flash.success", "settings.profile.updated");
    Ok(Redirect::to("/settings/profile"))
}

#[laravel::input]
#[validate(authenticated)]
pub struct DeleteAccount {
    #[serde(default)]
    confirm: String,
    #[validate(max_length(64))]
    code: Option<String>,
}

/// `DELETE /settings/profile`: typing DELETE confirms, and a 2FA account
/// also gives a current code, so a stolen session cannot erase it.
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
    if user.totp_confirmed_at.is_some() {
        let account = Account::User(user.clone());
        if let Err(error) = two_factor::verify(&account, form.code.as_deref().unwrap_or_default().trim()).await? {
            session.flash("flash.error", error.lang_key());
            return Ok(Redirect::to("/settings/profile"));
        }
    }
    let (id, email, locale) = (user.id, user.email.clone(), user.locale.clone());
    let removed = match accounts::delete(user).await? {
        Ok(removed) => removed,
        Err(error) => {
            session.flash("flash.error", error.to_string());
            return Ok(Redirect::to("/settings/profile"));
        }
    };
    if removed && let Err(error) = mail::send("account.deleted", &locale, &email, &[]).await {
        tracing::error!(%error, "account deleted mail failed");
    }
    // Signed out first: the account is gone, so the row has no actor.
    auth_guard.logout().await?;
    if removed {
        activity::log_system(&request, activity::Entry::user("user.deleted", id)).await;
    }
    session.flash("flash.success", "settings.profile.deleted");
    Ok(Redirect::to("/login"))
}
