//! Admin magic-link login.

use laravel::auth::{Auth, Authenticated};
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use laravel::view::View;

use crate::http::handlers::two_factor_challenges;
use crate::http::middleware::resolve_locale;
use crate::models::{Admin, User};
use crate::services::admin_auth::{self, IMPERSONATOR_KEY, SESSION_KEY};
use crate::services::{activity, mail};
use crate::support::lang;

#[laravel::input]
#[validate(anyone)]
pub struct MagicLinkRequest {
    #[transform(lowercase)]
    #[validate(required, email, max_length(255))]
    email: String,
}

pub async fn show(session: Session) -> laravel::Result<View> {
    let sent: Option<String> = session.get("login.sent");
    let locale = session.get::<String>("locale").unwrap_or_else(|| lang::FALLBACK.into());
    Ok(view(
        "auth.login",
        data! {
            prefix => "admin.login",
            action => "/admin/login/magic-link",
            sent => sent.map(|key| lang::get(&locale, &key)),
            minutes => crate::services::auth::link_minutes().await?,
        },
    ))
}

/// Answers the same whether or not the address is an admin.
pub async fn send(session: Session, input: ValidRequest<MagicLinkRequest>) -> laravel::Result<Redirect> {
    let (form, _) = input.into_parts();
    if let Some((admin, raw)) = admin_auth::request_magic_link(&form.email).await? {
        let link = crate::support::links::mailed(&format!("/admin/login/magic/{raw}"));
        let locale = if admin.locale.is_empty() { "en" } else { &admin.locale };
        let data = [
            ("link", link),
            ("minutes", crate::services::auth::link_minutes().await?.to_string()),
        ];
        if let Err(error) = mail::send("admin.magic_link", locale, &admin.email, &data).await {
            tracing::error!(%error, "admin magic link mail failed");
        }
    }
    session.flash("login.sent", "admin.magic_link_sent");
    Ok(Redirect::to("/admin/login"))
}

/// Confirm-before-use: a mail scanner's prefetch never spends the link.
pub async fn confirm(Params(token): Params<String>, request: Request) -> laravel::Result<Response> {
    let Some(preview) = admin_auth::preview(&token).await? else {
        tracing::warn!(link = "admin", ip = %request.ip(), "invalid or used magic link");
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
            if matches!(error, admin_auth::AdminAuthError::InvalidLink) {
                tracing::warn!(link = "admin", ip = %request.ip(), "invalid or used magic link");
            }
            session.flash("flash.error", error.to_string());
            return Ok(Redirect::to("/admin/login"));
        }
    };
    if admin.totp_confirmed_at.is_some() {
        two_factor_challenges::start(session, "admin", admin.id).await?;
        return Ok(Redirect::to("/login/2fa"));
    }
    Ok(Redirect::to(sign_in(&members, &request, &admin).await?))
}

/// Starts the admin's session beside any member's and says where to go.
/// Signing in as an admin ends an impersonation in progress, so the panel
/// never opens while acting as a member.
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

/// Ends the whole session, as the member logout does.
pub async fn logout(Authenticated(admin): Authenticated<Admin>, request: Request) -> laravel::Result<Redirect> {
    activity::log_admin(&request, admin.id, activity::Entry::admin("admin.logout", admin.id)).await;
    request.session()?.invalidate()?;
    Ok(Redirect::to("/admin/login"))
}
