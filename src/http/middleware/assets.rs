use laravel::http::{Next, middleware};
use laravel::prelude::*;

/// Lets browsers and CDNs keep versioned UI assets for a year: vendored
/// files carry their version in the path and project files are linked with
/// a content hash (`?v=`). Other `/ui/` files are revalidated on every load
/// (Go `StaticCache`).
#[middleware]
pub async fn static_cache(request: Request, next: Next) -> Response {
    let path = request.path().to_string();
    let versioned = path.starts_with("/ui/vendor/")
        || request
            .uri()
            .query()
            .is_some_and(|query| query.split('&').any(|pair| pair.starts_with("v=") && pair.len() > 2));
    let mut response = next.run(request).await;
    if path.starts_with("/ui/") && response.status().is_success() {
        let value = if versioned {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        response
            .headers_mut()
            .insert("Cache-Control", value.parse().expect("static header"));
    }
    response
}
