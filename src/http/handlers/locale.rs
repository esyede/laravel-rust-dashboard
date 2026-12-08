//! `GET /locale/{locale}`: switches the language and goes back (M0-3).

use laravel::auth::Auth;
use laravel::model::update;
use laravel::prelude::*;

use crate::http::middleware::current_admin;
use crate::models::User;
use crate::services::settings::Settings;
use crate::support::lang;

pub async fn update(auth: Auth<User>, Params(locale): Params<String>, request: Request) -> laravel::Result<Redirect> {
    if !lang::LOCALES.contains(&locale.as_str()) {
        return Ok(Redirect::to("/"));
    }
    // Locked to one language: nothing to switch, and the stored choices
    // stay for when the lock is lifted.
    if Settings::load().await?.locked_locale().is_some() {
        return Ok(Redirect::back());
    }
    request.session()?.put("locale", &locale);
    if let Some(mut user) = auth.user().await? {
        update!(user { locale: &locale }).await?;
    }
    if let Some(mut admin) = current_admin(&request).await {
        update!(admin { locale: &locale }).await?;
    }
    Ok(Redirect::back())
}
