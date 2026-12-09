use laravel::http::{Next, middleware};
use laravel::prelude::*;
use serde_json::Value;

use crate::services::settings::Settings;
use crate::services::turnstile;

/// Checks the login and register forms' Turnstile token while the feature
/// is on, and sends a failed one back to its form. It runs before the route's throttle,
/// so a post that fails the challenge never spends the buckets of the
/// address it names.
#[middleware]
pub async fn verify_turnstile(mut request: Request, next: Next) -> laravel::Result<Response> {
    let settings = Settings::load().await?;
    if turnstile::site_key(&settings).is_some() {
        request.load_input().await?;
        let input = request.parse::<Value>().unwrap_or_default();
        let token = input.get("cf-turnstile-response").and_then(Value::as_str);
        if let Err(key) = turnstile::verify(&settings, token, &request.ip().to_string()).await {
            request.session()?.flash("flash.error", key);
            let back = if request.path() == "/register" {
                "/register"
            } else {
                "/login"
            };
            return Ok(Redirect::to(back).into_response());
        }
    }
    Ok(next.run(request).await)
}
