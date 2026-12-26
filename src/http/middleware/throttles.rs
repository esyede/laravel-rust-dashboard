//! Named throttles whose buckets depend on the request; a throttled
//! request gets a 429.

use laravel::auth::Auth;
use laravel::http::{Next, middleware};
use laravel::prelude::*;
use laravel::rate_limit::{self, Limit, TooManyAttempts};

use serde_json::Value;

use crate::http::handlers::two_factor_challenges;
use crate::models::User;
use crate::services::auth::{hash_token, normalize_email};
use crate::services::login_guard;
use crate::services::settings::Settings;

async fn spend(request: &Request, buckets: &[(String, Limit)]) -> laravel::Result<()> {
    for (key, limit) in buckets {
        if let Err(limited) = rate_limit::attempt(key, *limit).await? {
            let bucket = key.splitn(3, ':').take(2).collect::<Vec<_>>().join(":");
            return Err(throttled(request, &bucket, limited));
        }
    }
    Ok(())
}

/// The 429 for a refused request, logged.
fn throttled(request: &Request, bucket: &str, limited: TooManyAttempts) -> laravel::Error {
    warn_throttled(request, bucket);
    limited.into()
}

/// A log line, not an activity row, so a flood cannot fill the table; the
/// bucket's key is left out, as it may hold an address.
pub(super) fn warn_throttled(request: &Request, bucket: &str) {
    tracing::warn!(bucket, ip = %request.ip(), "rate limit hit");
}

fn ten_minutes(max: u32) -> Limit {
    Limit::per(max, 10.minutes())
}

/// The posted `email`, as the account lookup reads it, so " A@b.com" and
/// "a@b.com" share one bucket. Read before validation: a post that fails it
/// spends the buckets too.
async fn posted_email(request: &mut Request) -> laravel::Result<String> {
    request.load_input().await?;
    let input = request.parse::<Value>().unwrap_or_default();
    Ok(normalize_email(
        input.get("email").and_then(Value::as_str).unwrap_or_default(),
    ))
}

/// Anything that mails a sign-in or confirmation link: the member login
/// and the email change. The sizes come from the login-protection settings.
#[middleware]
pub async fn throttle_magic_link(request: Request, next: Next) -> laravel::Result<Response> {
    throttle_mail_form(request, next, login_guard::MailForm::Login, "magic-link").await
}

#[middleware]
pub async fn throttle_signup(request: Request, next: Next) -> laravel::Result<Response> {
    throttle_mail_form(request, next, login_guard::MailForm::Signup, "signup").await
}

async fn throttle_mail_form(
    mut request: Request,
    next: Next,
    form: login_guard::MailForm,
    bucket: &str,
) -> laravel::Result<Response> {
    let email = posted_email(&mut request).await?;
    let settings = Settings::load().await?;
    if let Err(limited) = login_guard::throttle(form, &email, &request.ip_network(), &settings).await? {
        return Err(throttled(&request, bucket, limited));
    }
    Ok(next.run(request).await)
}

/// The admin login has buckets of its own, so traffic on the open member
/// login never blocks an admin.
#[middleware]
pub async fn throttle_admin_magic_link(mut request: Request, next: Next) -> laravel::Result<Response> {
    let email = posted_email(&mut request).await?;
    if let Err(limited) = login_guard::throttle_admin(&email, &request.ip_network()).await? {
        return Err(throttled(&request, "admin-magic-link", limited));
    }
    Ok(next.run(request).await)
}

/// 2FA enable/disable/recovery codes: codes are six digits, so guesses are
/// capped per IP and per session.
#[middleware]
pub async fn throttle_two_factor(request: Request, next: Next) -> laravel::Result<Response> {
    let mut buckets = vec![(format!("2fa:ip:{}", request.ip_network()), ten_minutes(30))];
    if let Ok(session) = request.session() {
        buckets.push((format!("2fa:session:{}", session.id()), ten_minutes(10)));
    }
    spend(&request, &buckets).await?;
    Ok(next.run(request).await)
}

/// The sign-in challenge: the session's wrong-answer counter starts over
/// with every magic link, so guesses are also capped per account.
#[middleware]
pub async fn throttle_two_factor_login(request: Request, next: Next) -> laravel::Result<Response> {
    let mut buckets = vec![(format!("2fa-login:ip:{}", request.ip_network()), ten_minutes(30))];
    if let Some((kind, id)) = request.session().ok().and_then(two_factor_challenges::pending) {
        let settings = Settings::load().await?;
        let size = |key: &str| settings.int(key).clamp(1, u32::MAX as i64) as u32;
        let (hour, day) = (
            size("login.two_factor_account_hour"),
            size("login.two_factor_account_day"),
        );
        // The size is part of the key, so a changed setting starts fresh buckets.
        buckets.push((format!("2fa-login:account:{hour}:{kind}:{id}"), Limit::per_hour(hour)));
        buckets.push((format!("2fa-login:account-day:{day}:{kind}:{id}"), Limit::per_day(day)));
    }
    spend(&request, &buckets).await?;
    Ok(next.run(request).await)
}

/// "This wasn't me" links carry no email, so they are capped per IP and
/// per link (by its hash).
#[middleware]
pub async fn throttle_device_revoke(request: Request, next: Next) -> laravel::Result<Response> {
    let token = request.path().rsplit('/').next().unwrap_or_default();
    spend(
        &request,
        &[
            (format!("device-revoke:ip:{}", request.ip_network()), ten_minutes(30)),
            (format!("device-revoke:link:{}", hash_token(token)), ten_minutes(10)),
        ],
    )
    .await?;
    Ok(next.run(request).await)
}

/// Starting a trial, a checkout or a payment calls the gateway, so each is
/// capped per member and per team.
#[middleware]
pub async fn throttle_billing(auth: Auth<User>, request: Request, next: Next) -> laravel::Result<Response> {
    let team = request
        .path()
        .strip_prefix("/teams/")
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_default()
        .to_string();
    let mut buckets = vec![(format!("billing:team:{team}"), ten_minutes(20))];
    if let Some(user) = auth.user().await? {
        buckets.push((format!("billing:user:{}", user.id), ten_minutes(10)));
    }
    spend(&request, &buckets).await?;
    Ok(next.run(request).await)
}

/// Payment callbacks, per IP: anyone can post one, and each is recorded.
/// A gateway retries a refused callback, so a burst is not lost.
#[middleware]
pub async fn throttle_webhooks(request: Request, next: Next) -> laravel::Result<Response> {
    spend(
        &request,
        &[(format!("webhook:ip:{}", request.ip_network()), Limit::per_minute(240))],
    )
    .await?;
    Ok(next.run(request).await)
}

/// The MCP endpoint, per IP, before a token is looked at.
#[middleware]
pub async fn throttle_mcp(request: Request, next: Next) -> laravel::Result<Response> {
    spend(
        &request,
        &[(format!("mcp:ip:{}", request.ip_network()), Limit::per_minute(300))],
    )
    .await?;
    Ok(next.run(request).await)
}
