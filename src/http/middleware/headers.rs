use laravel::http::{Next, middleware};
use laravel::prelude::*;
use laravel::view;

/// Serves the Turnstile widget: its script and its iframe.
pub const TURNSTILE_ORIGIN: &str = "https://challenges.cloudflare.com";

/// Browser hardening on every response. Scripts come from the app, the
/// nonced theme boot and Turnstile only; 'unsafe-eval' stays because
/// Alpine and htmx's hx-on evaluate attribute expressions. No framing, no
/// Referer leaking token URLs (/invitations/<token>) to other sites, and
/// HSTS when the app is served over HTTPS.
#[middleware]
pub async fn security_headers(request: Request, next: Next) -> Response {
    let nonce = laravel::str::random(32);
    view::use_csp_nonce(&nonce);
    let response = next.run(request).await;

    let policy = [
        "default-src 'self'".to_string(),
        format!("script-src 'self' 'nonce-{nonce}' 'unsafe-eval' {TURNSTILE_ORIGIN}"),
        "style-src 'self' 'unsafe-inline'".into(),
        "img-src 'self' data: blob: https://tripay.co.id".into(),
        "font-src 'self' data:".into(),
        "connect-src 'self'".into(),
        format!("frame-src {TURNSTILE_ORIGIN}"),
        "object-src 'none'".into(),
        "base-uri 'self'".into(),
        "frame-ancestors 'none'".into(),
    ]
    .join("; ");
    let response = response.with_headers([
        ("content-security-policy", policy),
        ("x-frame-options", "DENY".into()),
        ("x-content-type-options", "nosniff".into()),
        ("referrer-policy", "same-origin".into()),
    ]);
    if laravel::config().app.url.to_ascii_lowercase().starts_with("https://") {
        response.with_header("strict-transport-security", "max-age=31536000; includeSubDomains")
    } else {
        response
    }
}
