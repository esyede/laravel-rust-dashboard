//! Named throttles whose buckets depend on the request (Go
//! `RateLimiter().ForWithLimits`); a throttled request gets a 429.

use laravel::http::{Next, middleware};
use laravel::prelude::*;
use laravel::rate_limit::{self, Limit};

use crate::http::handlers::two_factor_challenges;
use crate::services::auth::hash_token;

async fn spend(buckets: &[(String, Limit)]) -> laravel::Result<()> {
    for (key, limit) in buckets {
        rate_limit::attempt(key, *limit).await??;
    }
    Ok(())
}

fn ten_minutes(max: u32) -> Limit {
    Limit::per(max, 10.minutes())
}

/// 2FA enable/disable/recovery codes: codes are six digits, so guesses are
/// capped per IP and per session.
#[middleware]
pub async fn throttle_two_factor(request: Request, next: Next) -> laravel::Result<Response> {
    let mut buckets = vec![(format!("2fa:ip:{}", request.ip()), ten_minutes(30))];
    if let Ok(session) = request.session() {
        buckets.push((format!("2fa:session:{}", session.id()), ten_minutes(10)));
    }
    spend(&buckets).await?;
    Ok(next.run(request).await)
}

/// The sign-in challenge: the session's wrong-answer counter starts over
/// with every magic link, so guesses are also capped per account.
#[middleware]
pub async fn throttle_two_factor_login(request: Request, next: Next) -> laravel::Result<Response> {
    let mut buckets = vec![(format!("2fa-login:ip:{}", request.ip()), ten_minutes(30))];
    if let Some((kind, id)) = request.session().ok().and_then(two_factor_challenges::pending) {
        buckets.push((format!("2fa-login:account:{kind}:{id}"), Limit::per_hour(10)));
        buckets.push((format!("2fa-login:account-day:{kind}:{id}"), Limit::per_day(20)));
    }
    spend(&buckets).await?;
    Ok(next.run(request).await)
}

/// "This wasn't me" links carry no email, so they are capped per IP and
/// per link (by its hash).
#[middleware]
pub async fn throttle_device_revoke(request: Request, next: Next) -> laravel::Result<Response> {
    let token = request.path().rsplit('/').next().unwrap_or_default();
    spend(&[
        (format!("device-revoke:ip:{}", request.ip()), ten_minutes(30)),
        (format!("device-revoke:link:{}", hash_token(token)), ten_minutes(10)),
    ])
    .await?;
    Ok(next.run(request).await)
}
