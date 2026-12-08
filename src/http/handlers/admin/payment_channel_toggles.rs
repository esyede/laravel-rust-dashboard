//! `PATCH /admin/billing/channels/{channel}/toggle`: the row's switch.

use laravel::auth::Authenticated;
use laravel::db::{self, col, values};
use laravel::prelude::*;
use laravel::validation::ValidRequest;

use super::payment_channels::{find, log, row};
use crate::models::Admin;

#[laravel::input]
#[validate(authenticated)]
pub struct Toggle {
    active: Option<String>,
}

pub async fn update(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    input: ValidRequest<Toggle>,
) -> laravel::Result<Response> {
    let channel = find(id).await?;
    let (toggle, request) = input.into_parts();
    let active = toggle.active.as_deref() == Some("true");
    db::table("payment_channels")
        .filter(col("id").eq(channel.id))
        .update(values! { is_active: active, updated_at: laravel::now().timestamp() })
        .await?;
    let channel = find(id).await?;
    let action = if active {
        "admin.channel_enabled"
    } else {
        "admin.channel_disabled"
    };
    log(&request, &admin, action, &channel).await;
    Ok(view("admin.billing.channel_row", data! { row => row(&channel) }).into_response())
}
