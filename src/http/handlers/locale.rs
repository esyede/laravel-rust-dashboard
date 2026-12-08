//! `GET /locale/{locale}`: switches the language and goes back.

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
        return Ok(back(&request));
    }
    request.session()?.put("locale", &locale);
    if let Some(mut user) = auth.user().await? {
        update!(user { locale: &locale }).await?;
    }
    if let Some(mut admin) = current_admin(&request).await {
        update!(admin { locale: &locale }).await?;
    }
    Ok(back(&request))
}

/// Back to the page the switch was clicked on, only on this host: a
/// forged Referer must not turn the switch into an open redirect.
fn back(request: &Request) -> Redirect {
    let host = request.header("host").unwrap_or_default();
    let same_site = request
        .header("referer")
        .and_then(|referer| url::Url::parse(referer).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .filter(|url| {
            url.host_str().map(|h| match url.port() {
                Some(port) => format!("{h}:{port}"),
                None => h.to_string(),
            }) == Some(host.to_string())
        });
    match same_site {
        Some(url) => Redirect::to(url.to_string()),
        None => Redirect::to("/"),
    }
}
