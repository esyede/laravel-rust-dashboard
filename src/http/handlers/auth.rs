//! Member magic-link login (PRD §6 guest block, M1).

use laravel::auth::Auth;
use laravel::prelude::*;
use laravel::view::View;

use crate::http::handlers::invitation_links::LOGIN_INTENT;
use crate::http::handlers::two_factor_challenges;
use crate::http::middleware::{resolve_locale, session_locale};
use crate::models::User;
use laravel::validation::{InvalidInput, ValidRequest};

use crate::services::notifications::notify;
use crate::services::settings::Settings;
use crate::services::{activity, admin_auth, auth, devices, email_domain, login_guard, mail, turnstile};
use crate::support::lang;

#[laravel::input]
#[validate(anyone)]
pub struct MagicLinkRequest {
    #[transform(lowercase)]
    #[validate(required, email, max_length(255))]
    email: String,
    /// The honeypot: a blank field arrives as null, so it is optional.
    contact_fax: Option<String>,
    #[serde(default, rename = "cf-turnstile-response")]
    turnstile: Option<String>,
}

#[laravel::auth::page(login)]
pub async fn show(session: Session) -> laravel::Result<View> {
    login_guard::stamp_form(&session);
    let settings = Settings::load().await?;
    let sent: Option<String> = session.get("login.sent");
    let locale = session.get::<String>("locale").unwrap_or_else(|| lang::FALLBACK.into());
    Ok(view(
        "auth.login",
        data! {
            prefix => "auth.login",
            action => "/login/magic-link",
            sent => sent.map(|key| lang::get(&locale, &key)),
            honeypot => login_guard::HONEYPOT_FIELD,
            turnstile_site_key => turnstile::site_key(&settings),
        },
    ))
}

/// Always answers "check your email" so the form never reveals which
/// addresses have an account (M1-5); bots and bounced addresses get the
/// same answer without a mail.
pub async fn send(session: Session, input: ValidRequest<MagicLinkRequest>) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    let settings = Settings::load().await?;
    let sent = || {
        session.flash("login.sent", "auth.magic_link_sent");
        Redirect::to("/login").into_response()
    };
    let refuse = |key: &str| {
        session.flash("flash.error", key);
        Redirect::to("/login").into_response()
    };

    // Before the rate limit, so a failed challenge never uses up the
    // buckets of the address it names.
    if let Err(key) = turnstile::verify(&settings, form.turnstile.as_deref(), &request.ip().to_string()).await {
        return Ok(refuse(key));
    }
    if form.contact_fax.as_deref().is_some_and(|value| !value.is_empty()) {
        tracing::info!(ip = %request.ip(), "login: honeypot filled, no mail sent");
        return Ok(sent());
    }
    if login_guard::posted_too_fast(&session, &settings) {
        return Ok(refuse("auth.login.too_fast"));
    }
    login_guard::throttle(&form.email, &request.ip().to_string(), &settings).await??;
    if !email_domain::accepts_mail(&form.email, &settings).await {
        let mut errors = InvalidInput::new();
        errors.add("email", "auth.login.domain_rejected");
        return Ok(Redirect::to("/login").with_errors(errors).into_response());
    }
    if login_guard::suppressed(&form.email).await? {
        return Ok(sent());
    }
    if !login_guard::take_login_mail(&request, &settings).await {
        return Ok(refuse("auth.login.daily_cap"));
    }

    let raw = auth::request_magic_link(&form.email).await?;
    let link = laravel::url::to(&format!("/login/magic/{raw}"));
    let locale = match User::first_where(User::email.eq(&form.email)).await? {
        Some(user) => user.locale,
        None => session_locale(&session).await,
    };
    if let Err(error) = mail::send("auth.magic_link", &locale, &form.email, &[("link", link)]).await {
        tracing::error!(%error, "magic link mail failed");
    }
    Ok(sent())
}

/// GET opens a confirmation page: mail scanners that prefetch links never
/// use the token; only the button (a POST with CSRF) does.
pub async fn confirm(Params(token): Params<String>, request: Request) -> laravel::Result<Response> {
    let locale = resolve_locale(&request).await;
    let Some(preview) = auth::preview(&token).await? else {
        request.session()?.flash("flash.error", "auth.invalid_link");
        return Ok(Redirect::to("/login").into_response());
    };
    let (title, body, submit) = if preview.purpose == auth::PURPOSE_EMAIL_CHANGE {
        ("email_change_title", "email_change_body", "email_change_submit")
    } else {
        ("login_title", "login_body", "submit")
    };
    let key = |name: &str| format!("auth.magic_confirm.{name}");
    Ok(view(
        "auth.magic_confirm",
        data! {
            action => format!("/login/magic/{token}"),
            title => lang::get(&locale, &key(title)),
            body => lang::get_with(&locale, &key(body), &[("email", preview.email.clone())]),
            submit => lang::get(&locale, &key(submit)),
        },
    )
    .with_header("Cache-Control", "no-store")
    .into_response())
}

pub async fn consume(
    auth_guard: Auth<User>,
    Params(token): Params<String>,
    request: Request,
) -> laravel::Result<Redirect> {
    let session = request.session()?;
    if auth::preview(&token)
        .await?
        .is_some_and(|t| t.purpose == auth::PURPOSE_EMAIL_CHANGE)
    {
        return change_email(&auth_guard, &request, &token).await;
    }
    let signup_enabled = Settings::load().await?.bool("auth.signup_enabled");
    let (user, _is_new) = match auth::consume_magic_link(&token, signup_enabled).await? {
        Ok(result) => result,
        Err(error) => {
            session.flash("flash.error", error.lang_key());
            return Ok(Redirect::to("/login"));
        }
    };
    // 2FA accounts pass a second factor before the session starts (I16),
    // even after the feature is switched off: the switch hides enrolment.
    if user.totp_confirmed_at.is_some() {
        two_factor_challenges::start(session, "user", user.id);
        return Ok(Redirect::to("/login/2fa"));
    }
    Ok(Redirect::to(sign_in(&auth_guard, &request, &user).await?))
}

/// Starts the member's session and says where to go next.
pub async fn sign_in(auth_guard: &Auth<User>, request: &Request, user: &User) -> laravel::Result<String> {
    let session = request.session()?;
    // A fresh member login is never an impersonation (stale state).
    session.forget(admin_auth::IMPERSONATOR_KEY);
    auth_guard.login(user).await?;
    session.put("locale", &user.locale);
    if Settings::load().await?.feature("devices")
        && let Err(error) = devices::register(request, user, true).await
    {
        tracing::error!(%error, "register device");
    }
    let entry = activity::Entry {
        action: "auth.login",
        subject_type: "user",
        subject_id: user.id,
        team_id: None,
        properties: None,
    };
    activity::log(request, user.id, entry).await;
    if auth::needs_onboarding(user) {
        return Ok("/onboarding".into());
    }
    Ok(session
        .pull::<String>(LOGIN_INTENT)
        .unwrap_or_else(|| "/dashboard".into()))
}

pub async fn logout(auth_guard: Auth<User>, request: Request) -> laravel::Result<Redirect> {
    let session = request.session()?;
    if let Some(user) = auth_guard.user().await? {
        let entry = activity::Entry {
            action: "auth.logout",
            subject_type: "user",
            subject_id: user.id,
            team_id: None,
            properties: None,
        };
        activity::log(&request, user.id, entry).await;
        // Logging out takes this device off the devices list.
        if !session.has(admin_auth::IMPERSONATOR_KEY)
            && let Some(device) = devices::current(&request)
        {
            devices::revoke_one(&user, device).await?;
        }
    }
    auth_guard.logout().await?;
    session.invalidate()?;
    Ok(Redirect::to("/login"))
}

async fn change_email(auth_guard: &Auth<User>, request: &Request, token: &str) -> laravel::Result<Redirect> {
    let session = request.session()?;
    if session.has(admin_auth::IMPERSONATOR_KEY) {
        session.flash("flash.error", "auth.email_change.impersonating");
        return Ok(Redirect::to("/settings/profile"));
    }
    let (user, previous) = match auth::consume_email_change(token, auth_guard.id().await?).await? {
        Ok(changed) => changed,
        Err(error) => {
            session.flash("flash.error", error.lang_key());
            return Ok(Redirect::to("/login"));
        }
    };
    if !previous.is_empty() && previous != user.email {
        let data = [("email", user.email.clone())];
        if let Err(error) = mail::send("auth.email_changed", &user.locale, &previous, &data).await {
            tracing::error!(%error, "email changed notice failed");
        }
    }
    let url = serde_json::json!({ "url": "/settings/profile" });
    notify(
        &user,
        "security.email_changed",
        &[("email", user.email.clone())],
        Some(url),
    )
    .await;
    // Only the session that confirmed the change keeps the new address.
    devices::revoke_others(&user, devices::current(request)).await?;
    session.flash("flash.success", "auth.email_change.changed");
    Ok(Redirect::to("/settings/profile"))
}
