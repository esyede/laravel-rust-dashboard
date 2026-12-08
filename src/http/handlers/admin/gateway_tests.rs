//! `POST /admin/features/billing/gateways/{gateway}/test`: tries the saved
//! credentials; the outcome shows inline.

use laravel::auth::Authenticated;
use laravel::prelude::*;

use super::gateway_settings::find;
use crate::http::middleware::resolve_locale;
use crate::models::Admin;
use crate::services::payment_gateways::Error;
use crate::support::lang;

pub async fn store(
    Authenticated(_admin): Authenticated<Admin>,
    Params(name): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let gateway = find(&name)?;
    let locale = resolve_locale(&request).await;
    let label = [("gateway", gateway.label().to_string())];
    let (ok, message) = match gateway.test().await? {
        Ok(()) => (true, lang::get_with(&locale, "ui.features.test_ok", &label)),
        Err(Error::NotConfigured) => (false, lang::get(&locale, "ui.features.test_not_configured")),
        Err(error) => {
            tracing::warn!(gateway = gateway.name(), ?error, "gateway connection test");
            (false, lang::get_with(&locale, "ui.features.test_failed", &label))
        }
    };
    Ok(view("components.test_result", data! { ok, message }).into_response())
}
