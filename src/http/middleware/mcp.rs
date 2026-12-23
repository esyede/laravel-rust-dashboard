use laravel::http::{Next, middleware};
use laravel::prelude::*;
use laravel::rate_limit::{self, Limit};
use serde_json::json;

use crate::http::middleware::throttles::warn_throttled;
use crate::models::{Admin, AdminMcpToken};
use crate::services::mcp_tokens;
use crate::services::settings::Settings;

/// The admin behind an MCP request, set by `authenticate_mcp`.
#[derive(Clone)]
pub struct McpCaller {
    pub token: AdminMcpToken,
    pub admin: Admin,
}

fn refusal(status: StatusCode, message: &str) -> Response {
    let mut response =
        Json(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32001, "message": message } })).into_response();
    *response.status_mut() = status;
    response
}

/// Guards `/api/mcp` with an admin's MCP token: 401 without a working
/// one, 403 for a browser page of another site (DNS rebinding), 429 past
/// `mcp.rate_per_minute` for the token.
#[middleware]
pub async fn authenticate_mcp(mut request: Request, next: Next) -> laravel::Result<Response> {
    let foreign = request
        .header("Origin")
        .is_some_and(|origin| origin.trim_end_matches('/') != laravel::config().app.url.trim_end_matches('/'));
    if foreign {
        return Ok(refusal(StatusCode::FORBIDDEN, "origin not allowed"));
    }
    let raw = request.bearer_token().unwrap_or_default().trim().to_string();
    let Some((token, admin)) = mcp_tokens::authenticate(&raw).await? else {
        let mut response = refusal(StatusCode::UNAUTHORIZED, "a valid MCP token is required");
        response.headers_mut().insert("WWW-Authenticate", "Bearer".parse()?);
        return Ok(response);
    };
    let settings = Settings::load().await?;
    if !admin.is_platform_operator() || (settings.admin_mfa_required() && admin.totp_confirmed_at.is_none()) {
        return Ok(refusal(StatusCode::FORBIDDEN, "operator access denied"));
    }
    let per_minute = settings.int("mcp.rate_per_minute").clamp(1, u32::MAX as i64) as u32;
    let key = format!("mcp:{per_minute}:{}", token.id);
    let attempt = match rate_limit::attempt(&key, Limit::per_minute(per_minute)).await {
        Ok(attempt) => attempt,
        Err(error) => {
            tracing::error!(%error, "rate limiter unavailable");
            let mut response = refusal(StatusCode::SERVICE_UNAVAILABLE, "try again later");
            response.headers_mut().insert("Retry-After", 5.into());
            return Ok(response);
        }
    };
    if let Err(throttled) = attempt {
        warn_throttled(&request, "mcp");
        let mut response = refusal(StatusCode::TOO_MANY_REQUESTS, "too many requests");
        response
            .headers_mut()
            .insert("Retry-After", throttled.retry_after().as_secs().max(1).into());
        return Ok(response);
    }
    mcp_tokens::touch(&token).await;
    request.extensions_mut().insert(McpCaller { token, admin });
    Ok(next.run(request).await)
}
