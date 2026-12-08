//! `POST /admin/billing/channels/import`: adds a gateway's channels that
//! are not here yet.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::json;

use crate::models::Admin;
use crate::services::payment_gateways::Gateway;
use crate::services::{activity, plans};

const BACK: &str = "/admin/billing/channels";

#[laravel::input]
#[validate(authenticated)]
pub struct Import {
    provider: Option<String>,
}

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<Import>,
) -> laravel::Result<Response> {
    let (import, request) = input.into_parts();
    let provider = import.provider.unwrap_or_default();
    let created = match Gateway::find(&provider) {
        Some(gateway) => plans::import_channels(gateway).await?,
        None => Err(crate::services::payment_gateways::Error::NotConfigured),
    };
    let created = match created {
        Ok(created) => created,
        Err(error) => {
            tracing::error!(?error, "import channels");
            request.session()?.flash("flash.error", "billing.errors.gateway");
            return Ok(Redirect::to(BACK).into_response());
        }
    };
    let entry = activity::Entry {
        action: "admin.channels_imported",
        subject_type: "payment_channel",
        subject_id: 0,
        team_id: None,
        properties: Some(json!({ "provider": provider, "created": created })),
    };
    activity::log_admin(&request, admin.id, entry).await;
    let message = if created == 0 {
        "billing.admin.channels_import_none"
    } else {
        "billing.admin.channels_imported"
    };
    request.session()?.flash("flash.success", message);
    Ok(Redirect::to(BACK).into_response())
}
