use laravel::http::{Next, middleware};
use laravel::prelude::*;

use crate::services::settings::Settings;

/// Closes a route while its feature is switched off: 404 for pages and the
/// API alike (Go `middleware.Feature`).
#[middleware]
pub async fn feature(request: Request, next: Next, key: &'static str) -> laravel::Result<Response> {
    if !Settings::load().await?.feature(key) {
        laravel::abort!(404);
    }
    Ok(next.run(request).await)
}
