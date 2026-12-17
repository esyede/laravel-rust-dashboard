//! `/admin/billing/channels`: the payment methods members can pick, each
//! routed to a gateway.

use laravel::auth::Authenticated;
use laravel::http::UploadedFile;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{Admin, PaymentChannel};
use crate::services::payment_gateways::Gateway;
use crate::services::{activity, plans};
use crate::support::{htmx, paging};

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    provider: Option<String>,
    status: Option<String>,
    group: Option<String>,
    #[validate(max_length(255))]
    code: Option<String>,
    #[validate(max_length(255))]
    name: Option<String>,
    per_page: Option<u64>,
}

fn blank(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|value| !value.is_empty())
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(mut filters): Query<Filters>,
) -> laravel::Result<Response> {
    filters.status = filters
        .status
        .filter(|status| matches!(status.as_str(), "active" | "inactive"));
    filters.group = filters
        .group
        .filter(|group| plans::CHANNEL_GROUPS.contains(&group.as_str()));
    let page = PaymentChannel::query()
        .filter(blank(&filters.provider).map(|provider| PaymentChannel::gateway.eq(provider)))
        .filter(
            filters
                .status
                .as_deref()
                .map(|status| PaymentChannel::is_active.eq(status == "active")),
        )
        .filter(blank(&filters.group).map(|group| PaymentChannel::group_name.eq(group)))
        .filter(blank(&filters.code).map(|code| PaymentChannel::code.contains(code)))
        .filter(blank(&filters.name).map(|name| PaymentChannel::name.contains(name)))
        .order_by(PaymentChannel::sort_order)
        .order_by(PaymentChannel::code)
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&page);
    let rows: Vec<Value> = page.items().iter().map(row).collect();
    let mut importable = Vec::new();
    for gateway in Gateway::ALL {
        if gateway.configured().await? {
            importable.push(json!([gateway.name(), gateway.label()]));
        }
    }
    let active = [
        &filters.provider,
        &filters.status,
        &filters.group,
        &filters.code,
        &filters.name,
    ]
    .iter()
    .any(|value| blank(value).is_some());
    Ok(view(
        "admin.billing.channels",
        data! { rows, pager, filters, active, importable, providers => providers(), groups => plans::CHANNEL_GROUPS,
        per_page => paging::per_page(filters.per_page) },
    )
    .into_response())
}

/// A channel as its table row shows it.
pub fn row(channel: &PaymentChannel) -> Value {
    let label = Gateway::find(&channel.gateway).map_or(channel.gateway.as_str(), |gateway| gateway.label());
    let fee = plans::fee(channel);
    json!({
        "id": channel.id, "code": channel.code, "name": channel.name, "group": channel.group_name,
        "fee": if fee.is_empty() { "—".to_string() } else { fee },
        "provider": label, "provider_code": channel.gateway_code, "active": channel.is_active,
        "limits": limits(channel), "icon": channel.icon,
    })
}

fn limits(channel: &PaymentChannel) -> String {
    match (channel.min_amount, channel.max_amount) {
        (0, 0) => String::new(),
        (min, 0) => format!("≥ {}", plans::idr(min)),
        (0, max) => format!("≤ {}", plans::idr(max)),
        (min, max) => format!("{} – {}", plans::idr(min), plans::idr(max)),
    }
}

fn providers() -> Vec<Value> {
    Gateway::ALL
        .iter()
        .map(|gateway| json!([gateway.name(), gateway.label()]))
        .collect()
}

pub async fn create(Authenticated(_admin): Authenticated<Admin>, request: Request) -> laravel::Result<Response> {
    let form = json!({ "id": 0, "code": "", "name": "", "description": "", "group": "", "gateway": "", "gateway_code": "",
                       "fee_flat": "", "fee_percent": "0", "fee_min": "", "fee_max": "", "min_amount": "", "max_amount": "",
                       "expiry_min": "", "expiry_max": "", "sort_order": "0", "icon": "", "active": true });
    render(&request, 200, form, plans::Errors::new()).await
}

fn zero_blank(value: u64) -> String {
    if value == 0 { String::new() } else { value.to_string() }
}

pub async fn edit(
    Authenticated(_admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    request: Request,
) -> laravel::Result<Response> {
    let row = find(id).await?;
    let form = json!({
        "id": row.id, "code": row.code, "name": row.name, "description": row.description.clone().unwrap_or_default(),
        "group": row.group_name, "gateway": row.gateway, "gateway_code": row.gateway_code,
        "fee_flat": zero_blank(row.fee_flat), "fee_percent": row.fee_percent, "fee_min": zero_blank(row.fee_min),
        "fee_max": zero_blank(row.fee_max), "min_amount": zero_blank(row.min_amount), "max_amount": zero_blank(row.max_amount),
        "expiry_min": zero_blank(row.expiry_min.max(0) as u64), "expiry_max": zero_blank(row.expiry_max.max(0) as u64),
        "sort_order": row.sort_order.to_string(), "icon": row.icon.clone().unwrap_or_default(), "active": row.is_active,
    });
    render(&request, 200, form, plans::Errors::new()).await
}

#[laravel::input]
#[validate(authenticated)]
pub struct ChannelForm {
    code: Option<String>,
    name: Option<String>,
    description: Option<String>,
    group: Option<String>,
    gateway: Option<String>,
    gateway_code: Option<String>,
    fee_flat: Option<String>,
    fee_percent: Option<String>,
    fee_min: Option<String>,
    fee_max: Option<String>,
    min_amount: Option<String>,
    max_amount: Option<String>,
    expiry_min: Option<String>,
    expiry_max: Option<String>,
    sort_order: Option<String>,
    status: Option<String>,
    icon: Option<UploadedFile>,
}

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<ChannelForm>,
) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    save(&request, &admin, form, None).await
}

pub async fn update(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    input: ValidRequest<ChannelForm>,
) -> laravel::Result<Response> {
    let row = find(id).await?;
    let (form, request) = input.into_parts();
    save(&request, &admin, form, Some(&row)).await
}

pub async fn destroy(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    request: Request,
) -> laravel::Result<Response> {
    let row = find(id).await?;
    PaymentChannel::query()
        .filter(PaymentChannel::id.eq(row.id))
        .delete()
        .await?;
    log(&request, &admin, "admin.channel_deleted", &row).await;
    request
        .session()?
        .flash("flash.success", "billing.admin.channel_deleted");
    Ok(htmx::location(&request, "/admin/billing/channels"))
}

async fn save(
    request: &Request,
    admin: &Admin,
    form: ChannelForm,
    row: Option<&PaymentChannel>,
) -> laravel::Result<Response> {
    let mut errors = plans::Errors::new();
    let mut amount = |field: &str, raw: &Option<String>| -> u64 {
        let raw = blank(raw).unwrap_or_default().replace('.', "");
        if raw.is_empty() {
            return 0;
        }
        raw.parse().unwrap_or_else(|_| {
            errors.insert(field.into(), "billing.errors.price");
            0
        })
    };
    let (fee_flat, fee_min, fee_max) = (
        amount("fee_flat", &form.fee_flat),
        amount("fee_min", &form.fee_min),
        amount("fee_max", &form.fee_max),
    );
    let (min_amount, max_amount) = (
        amount("min_amount", &form.min_amount),
        amount("max_amount", &form.max_amount),
    );
    let mut minutes = |raw: &Option<String>| -> i64 {
        blank(raw).map_or(0, |raw| {
            raw.parse().unwrap_or_else(|_| {
                errors.insert("expiry_max".into(), "billing.errors.channel_expiry");
                0
            })
        })
    };
    let (expiry_min, expiry_max) = (minutes(&form.expiry_min), minutes(&form.expiry_max));
    let icon_upload = match &form.icon {
        Some(file) => Some(file.bytes().await?.to_vec()).filter(|bytes| !bytes.is_empty()),
        None => None,
    };
    let input = plans::ChannelInput {
        code: form.code.clone().unwrap_or_default(),
        name: form.name.clone().unwrap_or_default(),
        description: form.description.clone().unwrap_or_default(),
        group: form.group.clone().unwrap_or_default(),
        gateway: form.gateway.clone().unwrap_or_default(),
        gateway_code: form.gateway_code.clone().unwrap_or_default(),
        fee_flat,
        fee_percent: blank(&form.fee_percent).unwrap_or_default().replace(',', "."),
        fee_min,
        fee_max,
        min_amount,
        max_amount,
        expiry_min,
        expiry_max,
        icon: row.and_then(|row| row.icon.clone()).unwrap_or_default(),
        icon_upload,
        sort_order: blank(&form.sort_order).and_then(|raw| raw.parse().ok()).unwrap_or(0),
        active: form.status.as_deref() == Some("active"),
    };
    for (field, key) in plans::validate_channel(&input, row).await? {
        errors.insert(field, key);
    }
    if !errors.is_empty() {
        return render(request, 422, posted(&form, row), errors).await;
    }
    let id = plans::save_channel(&input, row).await?;
    let action = match row {
        None => "admin.channel_created",
        Some(row) if row.gateway != input.gateway => "admin.channel_rerouted",
        Some(_) => "admin.channel_updated",
    };
    let saved = find(id).await?;
    log(request, admin, action, &saved).await;
    request.session()?.flash("flash.success", "billing.admin.channel_saved");
    Ok(htmx::location(request, "/admin/billing/channels"))
}

fn posted(form: &ChannelForm, row: Option<&PaymentChannel>) -> Value {
    json!({
        "id": row.map_or(0, |row| row.id),
        "code": row.map_or_else(|| form.code.clone().unwrap_or_default(), |row| row.code.clone()),
        "name": form.name, "description": form.description, "group": form.group, "gateway": form.gateway,
        "gateway_code": form.gateway_code, "fee_flat": form.fee_flat, "fee_percent": form.fee_percent,
        "fee_min": form.fee_min, "fee_max": form.fee_max, "min_amount": form.min_amount, "max_amount": form.max_amount,
        "expiry_min": form.expiry_min, "expiry_max": form.expiry_max, "sort_order": form.sort_order,
        "icon": row.and_then(|row| row.icon.clone()).unwrap_or_default(),
        "active": form.status.as_deref() == Some("active"),
    })
}

async fn render(request: &Request, status: u16, form: Value, errors: plans::Errors) -> laravel::Result<Response> {
    let template = if htmx::is_htmx(request) {
        "admin.billing.channel_form"
    } else {
        "admin.billing.channel_edit"
    };
    let mut response = view(
        template,
        data! { form, errors, providers => providers(), groups => plans::CHANNEL_GROUPS },
    )
    .into_response();
    *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
    Ok(response)
}

pub async fn find(id: u64) -> laravel::Result<PaymentChannel> {
    match PaymentChannel::find(id).await? {
        Some(row) => Ok(row),
        None => laravel::abort!(404),
    }
}

pub async fn log(request: &Request, admin: &Admin, action: &str, row: &PaymentChannel) {
    let entry = activity::Entry {
        action,
        subject_type: "payment_channel",
        subject_id: row.id,
        team_id: None,
        properties: Some(json!({ "code": row.code, "provider": row.gateway })),
    };
    activity::log_admin(request, admin.id, entry).await;
}
