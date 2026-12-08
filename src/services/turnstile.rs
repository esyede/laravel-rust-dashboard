//! Cloudflare Turnstile on the member login form (feature "turnstile").
//! The widget fills `cf-turnstile-response`; the server checks it once with
//! siteverify before a magic link is mailed.

use std::collections::HashMap;
use std::time::Duration;

use laravel::http::client;
use serde::Deserialize;

use crate::services::settings::Settings;

pub const VERIFY_URL: &str = "https://challenges.cloudflare.com/turnstile/v0/siteverify";
pub const FIELD: &str = "cf-turnstile-response";

pub const FAILED: &str = "auth.turnstile.failed";
pub const UNAVAILABLE: &str = "auth.turnstile.unavailable";

/// The key the form renders the widget with; None while the feature is off
/// or a key is missing (no challenge then).
pub fn site_key(settings: &Settings) -> Option<String> {
    if !settings.feature("turnstile") || settings.string("turnstile.secret_key").is_empty() {
        return None;
    }
    Some(settings.string("turnstile.site_key")).filter(|key| !key.is_empty())
}

#[derive(Deserialize)]
struct Answer {
    success: bool,
    #[serde(default, rename = "error-codes")]
    error_codes: Vec<String>,
}

/// Checks the posted widget token. Ok while Turnstile is not active; a
/// missing or rejected token is `FAILED`, Cloudflare not answering (or our
/// secret being wrong) `UNAVAILABLE`.
pub async fn verify(settings: &Settings, token: Option<&str>, ip: &str) -> Result<(), &'static str> {
    if site_key(settings).is_none() {
        return Ok(());
    }
    // Cloudflare tokens are at most 2048 characters.
    let token = token.unwrap_or_default();
    if token.is_empty() || token.len() > 2048 {
        return Err(FAILED);
    }
    let mut form = HashMap::from([
        ("secret", settings.string("turnstile.secret_key")),
        ("response", token.to_string()),
    ]);
    if !ip.is_empty() {
        form.insert("remoteip", ip.to_string());
    }
    // Below the request timeout, like the payment gateways.
    let response = match client::post(VERIFY_URL)
        .form(form)
        .timeout(Duration::from_secs(5))
        .await
    {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(%error, "turnstile siteverify failed");
            return Err(UNAVAILABLE);
        }
    };
    let status = response.status().as_u16();
    let answer = match (status, response.json::<Answer>()) {
        (200, Ok(answer)) => answer,
        _ => {
            tracing::warn!(status, "turnstile siteverify: unexpected answer");
            return Err(UNAVAILABLE);
        }
    };
    if answer.success {
        return Ok(());
    }
    // Our keys are wrong, not the visitor: worth an admin's look.
    if answer
        .error_codes
        .iter()
        .any(|code| code.starts_with("invalid-input-secret") || code == "missing-input-secret")
    {
        tracing::error!("turnstile: the secret key is invalid; check Settings › Features › Turnstile");
        return Err(UNAVAILABLE);
    }
    Err(FAILED)
}
