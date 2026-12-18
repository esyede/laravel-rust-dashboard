//! The member register form: name, email and the terms. It mails a link
//! that makes the account, or a login link when the address already has one,
//! so the answer never reveals which addresses are taken.

use laravel::prelude::*;
use laravel::validation::ValidRequest;
use laravel::view::View;

use crate::http::handlers::auth::{mail_login_link, screen};
use crate::http::middleware::session_locale;
use crate::models::User;
use crate::services::settings::Settings;
use crate::services::{auth, login_guard, mail, turnstile};
use crate::support::lang;

#[laravel::input]
#[validate(anyone)]
pub struct RegisterRequest {
    #[validate(required, max_length(255))]
    name: String,
    #[transform(lowercase)]
    #[validate(required, email, max_length(255))]
    email: String,
    #[serde(default)]
    #[validate(accepted)]
    terms: bool,
    /// The honeypot: a blank field arrives as null, so it is optional.
    contact_fax: Option<String>,
}

pub async fn create(session: Session) -> laravel::Result<Response> {
    let settings = Settings::load().await?;
    if !settings.bool("auth.signup_enabled") {
        session.flash("flash.error", "auth.signup_disabled");
        return Ok(Redirect::to("/login").into_response());
    }
    login_guard::stamp_form(&session);
    let sent: Option<String> = session.get("register.sent");
    let locale = session.get::<String>("locale").unwrap_or_else(|| lang::FALLBACK.into());
    let page: View = view(
        "auth.register",
        data! {
            sent => sent.map(|key| lang::get(&locale, &key)),
            honeypot => login_guard::HONEYPOT_FIELD,
            turnstile_site_key => turnstile::site_key(&settings),
            minutes => settings.int("login.link_minutes"),
        },
    );
    Ok(page.into_response())
}

pub async fn store(session: Session, input: ValidRequest<RegisterRequest>) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    let settings = Settings::load().await?;
    if !settings.bool("auth.signup_enabled") {
        session.flash("flash.error", "auth.signup_disabled");
        return Ok(Redirect::to("/login").into_response());
    }
    if let Some(answer) = screen(
        &session,
        &request,
        &settings,
        &form.email,
        form.contact_fax.as_deref(),
        "/register",
    )
    .await?
    {
        return Ok(answer);
    }
    let user = User::first_where(User::email.eq(&form.email)).await?;
    if !login_guard::reserve_mail(login_guard::MailForm::Signup, &request, &settings).await {
        session.flash("flash.error", "auth.register.daily_cap");
        return Ok(Redirect::to("/register").into_response());
    }
    match user {
        Some(user) => mail_login_link(&user).await?,
        None => {
            let raw = auth::request_signup_link(&form.email, &form.name).await?;
            let link = crate::support::links::mailed(&format!("/login/magic/{raw}"));
            let locale = session_locale(&session).await;
            let data = [
                ("link", link),
                ("minutes", settings.int("login.link_minutes").to_string()),
            ];
            if let Err(error) = mail::send("auth.signup", &locale, &form.email, &data).await {
                tracing::error!(%error, "signup link mail failed");
            }
        }
    }
    session.flash("register.sent", "auth.magic_link_sent");
    Ok(Redirect::to("/register").into_response())
}
