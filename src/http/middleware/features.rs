use laravel::http::{Next, middleware};
use laravel::prelude::*;

use crate::http::middleware::api_error;
use crate::services::settings::Settings;

/// Closes a route while its feature is switched off: 404 for pages and the
/// API alike (Go `middleware.Feature`).
#[middleware]
pub async fn feature(request: Request, next: Next, key: &'static str) -> laravel::Result<Response> {
    if !Settings::load().await?.feature(key) {
        if request.path().starts_with("/api/") {
            return Ok(api_error(&request, 404, "not_found", None).await);
        }
        laravel::abort!(404);
    }
    Ok(next.run(request).await)
}
