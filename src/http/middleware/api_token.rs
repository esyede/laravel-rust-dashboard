use laravel::http::{Next, middleware};
use laravel::prelude::*;
use laravel::rate_limit::{self, Limit, TooManyAttempts};
use serde_json::{Value, json};

use crate::http::middleware::resolve_locale;
use crate::http::middleware::throttles::warn_throttled;
use crate::models::{ApiToken, Team, User};
use crate::services::auth::hash_token;
use crate::services::settings::Settings;
use crate::services::team::{self, Permissions};
use crate::services::{api_tokens, entitlements};
use crate::support::lang;

/// The caller of a `/api/v1` request, set by `authenticate_token`.
#[derive(Clone)]
pub struct ApiCaller {
    pub token: ApiToken,
    pub user: User,
    pub team: Team,
}

/// The API's error envelope with a translated message.
pub async fn api_error(request: &Request, status: u16, code: &str, details: Option<Value>) -> Response {
    let locale = resolve_locale(request).await;
    let mut body = json!({ "message": lang::get(&locale, &format!("api.errors.{code}")), "code": code });
    if let Some(details) = details {
        body["details"] = details;
    }
    let mut response = Json(json!({ "error": body })).into_response();
    *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
    response
}

/// The API feature's requests a minute per token (60 by default), before
/// anything else: every answer
/// carries `X-RateLimit-Limit` and `-Remaining`; a refused one is a plain
/// 429 with `Retry-After` and `X-RateLimit-Reset`. The key is the whole
/// Authorization value (less a `Bearer ` prefix), so other schemes do not
/// share one bucket.
#[middleware]
pub async fn throttle_api(request: Request, next: Next) -> laravel::Result<Response> {
    let header = request.header("Authorization").unwrap_or_default();
    let raw = header.strip_prefix("Bearer ").unwrap_or(header).trim().to_string();
    let per_minute = Settings::load()
        .await?
        .int("api.rate_per_minute")
        .clamp(1, u32::MAX as i64) as u32;
    // The size is part of the key, so a changed setting starts a fresh bucket.
    let key = format!("api:token:{per_minute}:{}", hash_token(&raw));
    let attempt = match rate_limit::attempt(&key, Limit::per_minute(per_minute)).await {
        Ok(attempt) => attempt,
        Err(error) => return Ok(limiter_down(&request, &error).await),
    };
    match attempt {
        Ok(quota) => {
            let mut response = next.run(request).await;
            // A team over its own rate already says so in these headers.
            let headers = response.headers_mut();
            if !headers.contains_key("X-RateLimit-Limit") {
                headers.insert("X-RateLimit-Limit", quota.limit().into());
                headers.insert("X-RateLimit-Remaining", quota.remaining().into());
            }
            Ok(response)
        }
        Err(throttled) => {
            warn_throttled(&request, "api:token");
            Ok(too_many_requests(&throttled))
        }
    }
}

/// Guards the public API with a Bearer token: no session, 401 for a missing, revoked or expired token, 403
/// when the token's team may no longer use the API.
#[middleware]
pub async fn authenticate_token(mut request: Request, next: Next) -> laravel::Result<Response> {
    let raw = request.bearer_token().unwrap_or_default().trim().to_string();
    let Some((token, user)) = api_tokens::authenticate(&raw).await? else {
        return Ok(api_error(&request, 401, "unauthorized", None).await);
    };
    let team = match Team::find(token.team_id).await? {
        Some(team) if entitlements::team_allows(&team, "api").await? => team,
        _ => return Ok(api_error(&request, 403, "not_entitled", None).await),
    };
    // The creator must still hold manage_settings, the right tokens are
    // minted under: a membership changed outside the team screens would
    // otherwise leave the token alive.
    let role = team::role_in(&team, user.id).await?;
    if !role.is_some_and(|role| Permissions::of(&role).manage_settings) {
        if let Err(error) = team::revoke_api_tokens(user.id, team.id).await {
            tracing::error!(%error, "revoke api tokens of a member without manage_settings");
        }
        return Ok(api_error(&request, 401, "unauthorized", None).await);
    }
    // Every key of the team shares one bucket besides its own.
    let per_minute = entitlements::team_limit(&team, entitlements::LIMIT_API_TEAM_RATE)
        .await?
        .clamp(1, u32::MAX as i64) as u32;
    let key = format!("api:team:{per_minute}:{}", team.id);
    let attempt = match rate_limit::attempt(&key, Limit::per_minute(per_minute)).await {
        Ok(attempt) => attempt,
        Err(error) => return Ok(limiter_down(&request, &error).await),
    };
    if let Err(throttled) = attempt {
        warn_throttled(&request, "api:team");
        return Ok(too_many_requests(&throttled));
    }
    api_tokens::touch(&token).await;
    request.extensions_mut().insert(ApiCaller { token, user, team });
    Ok(next.run(request).await)
}

/// 503: the limiter's store does not answer, so try again later.
async fn limiter_down(request: &Request, error: &laravel::Error) -> Response {
    tracing::error!(%error, "rate limiter unavailable");
    let mut response = api_error(request, 503, "unavailable", None).await;
    response.headers_mut().insert("Retry-After", 5.into());
    response
}

/// The plain `429` with `Retry-After` and the bucket's `X-RateLimit-*` headers.
fn too_many_requests(throttled: &TooManyAttempts) -> Response {
    let seconds = throttled.retry_after().as_secs().max(1);
    let reset = laravel::now().timestamp().as_second() as u64 + seconds;
    let mut response = (StatusCode::TOO_MANY_REQUESTS, "Too Many Requests").into_response();
    let headers = response.headers_mut();
    headers.insert("Retry-After", seconds.into());
    headers.insert("X-RateLimit-Limit", throttled.limit().into());
    headers.insert("X-RateLimit-Remaining", 0.into());
    headers.insert("X-RateLimit-Reset", reset.into());
    response
}
