//! Admin magic-link login (PRD §6 admin guest block, M6-2).

use laravel::auth::{Auth, Authenticated};
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use laravel::view::View;

use crate::http::handlers::two_factor_challenges;
use crate::http::middleware::resolve_locale;
use crate::models::{Admin, User};
use crate::services::admin_auth::{self, IMPERSONATOR_KEY, SESSION_KEY};
use crate::services::settings::Settings;
use crate::services::{activity, login_guard, mail};
use crate::support::lang;

#[laravel::input]
#[validate(anyone)]
pub struct MagicLinkRequest {
    #[transform(lowercase)]
    #[validate(required, email, max_length(255))]
    email: String,
}

pub async fn show(session: Session) -> View {
    let sent: Option<String> = session.get("login.sent");
    let locale = session.get::<String>("locale").unwrap_or_else(|| lang::FALLBACK.into());
    view(
        "auth.login",
        data! {
            prefix => "admin.login",
            action => "/admin/login/magic-link",
            sent => sent.map(|key| lang::get(&locale, &key)),
            honeypot => login_guard::HONEYPOT_FIELD,
        },
    )
}

/// Answers the same whether or not the address is an admin (D8).
pub async fn send(session: Session, input: ValidRequest<MagicLinkRequest>) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let settings = Settings::load().await?;
    login_guard::throttle(&form.email, &request.ip().to_string(), &settings).await??;
    if let Some((admin, raw)) = admin_auth::request_magic_link(&form.email).await? {
        let link = laravel::url::to(&format!("/admin/login/magic/{raw}"));
        let locale = if admin.locale.is_empty() { "en" } else { &admin.locale };
        if let Err(error) = mail::send("admin.magic_link", locale, &admin.email, &[("link", link)]).await {
            tracing::error!(%error, "admin magic link mail failed");
        }
    }
    session.flash("login.sent", "admin.magic_link_sent");
    Ok(Redirect::to("/admin/login"))
}

/// Confirm-before-use: a mail scanner's prefetch never spends the link.
pub async fn confirm(Params(token): Params<String>, request: Request) -> laravel::Result<Response> {
    let Some(preview) = admin_auth::preview(&token).await? else {
        request.session()?.flash("flash.error", "admin.invalid_link");
        return Ok(Redirect::to("/admin/login").into_response());
    };
    let locale = resolve_locale(&request).await;
    let key = |name: &str| format!("auth.magic_confirm.{name}");
    Ok(view(
        "auth.magic_confirm",
        data! {
            action => format!("/admin/login/magic/{token}"),
            title => lang::get(&locale, &key("login_title")),
            body => lang::get_with(&locale, &key("login_body"), &[("email", preview.email.clone())]),
            submit => lang::get(&locale, &key("submit")),
        },
    )
    .with_header("Cache-Control", "no-store")
    .into_response())
}

pub async fn consume(
    members: Auth<User>,
    Params(token): Params<String>,
    request: Request,
) -> laravel::Result<Redirect> {
    let session = request.session()?;
    let admin = match admin_auth::consume_magic_link(&token).await? {
        Ok(admin) => admin,
        Err(error) => {
            session.flash("flash.error", error.to_string());
            return Ok(Redirect::to("/admin/login"));
        }
    };
    if admin.totp_confirmed_at.is_some() {
        two_factor_challenges::start(session, "admin", admin.id);
        return Ok(Redirect::to("/login/2fa"));
    }
    Ok(Redirect::to(sign_in(&members, &request, &admin).await?))
}

/// Starts the admin's session beside any member's and says where to go.
/// Signing in as an admin ends an impersonation in progress, so the panel
/// never opens while acting as a member (I10).
pub async fn sign_in(members: &Auth<User>, request: &Request, admin: &Admin) -> laravel::Result<String> {
    let session = request.session()?;
    if session.has(IMPERSONATOR_KEY) {
        session.forget(IMPERSONATOR_KEY);
        members.logout().await?;
    }
    session.regenerate()?;
    session.put(SESSION_KEY, admin.id);
    if !admin.locale.is_empty() {
        session.put("locale", &admin.locale);
    }
    activity::log_admin(request, admin.id, activity::Entry::admin("admin.login", admin.id)).await;
    Ok("/admin/dashboard".into())
}

/// Ends only the admin's session: a member signed in alongside stays (D7).
pub async fn logout(Authenticated(_admin): Authenticated<Admin>, session: Session) -> laravel::Result<Redirect> {
    session.forget(SESSION_KEY);
    session.regenerate()?;
    Ok(Redirect::to("/admin/login"))
}
