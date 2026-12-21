//! `/admin/billing/plans`: the plans on sale and the default plan.

use std::collections::BTreeMap;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{Admin, Plan};
use crate::services::payment_gateways::Gateway;
use crate::services::{activity, billing, entitlements, plans};
use crate::support::{htmx, paging};

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    #[validate(max_length(255))]
    q: Option<String>,
    status: Option<String>,
    per_page: Option<u64>,
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(mut filters): Query<Filters>,
) -> laravel::Result<Response> {
    filters.status = filters
        .status
        .filter(|status| matches!(status.as_str(), "active" | "archived"));
    let q = filters.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let page = Plan::query()
        .filter(
            filters
                .status
                .as_deref()
                .map(|status| Plan::is_active.eq(status == "active")),
        )
        .filter(q.map(|q| Plan::name.contains(q) | Plan::code.contains(q)))
        .order_by(Plan::sort_order)
        .order_by(Plan::id)
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&page);
    let ids: Vec<u64> = page.items().iter().map(|plan| plan.id).collect();
    let subscribers = plans::subscribers(&ids).await?;
    let rows: Vec<Value> = page
        .items()
        .iter()
        .map(|plan| {
            json!({
                "id": plan.id, "code": plan.code, "name": plan.name, "active": plan.is_active, "default": plan.is_default,
                "monthly": price_or_dash(plan.price_monthly), "yearly": price_or_dash(plan.price_yearly),
                "subscribers": subscribers.get(&plan.id).copied().unwrap_or(0),
            })
        })
        .collect();
    let gateways = gateway_rows().await?;
    let any_gateway = gateways.iter().any(|row| row["configured"] == true);
    let active = filters.status.is_some() || q.is_some();
    Ok(view(
        "admin.billing.plans",
        data! { rows, pager, filters, active, gateways, any_gateway, per_page => paging::per_page(filters.per_page) },
    )
    .into_response())
}

fn price_or_dash(price: u64) -> String {
    if price == 0 { "—".into() } else { plans::idr(price) }
}

/// The registered gateways as the admin pages list them.
pub async fn gateway_rows() -> laravel::Result<Vec<Value>> {
    let mut rows = Vec::new();
    for gateway in Gateway::ALL {
        rows.push(json!({
            "name": gateway.name(), "label": gateway.label(), "configured": gateway.configured().await?,
            "mode": gateway.mode().await?, "callback": billing::absolute(&gateway.callback_path()),
            "has_settings": !gateway.settings().is_empty(),
        }));
    }
    Ok(rows)
}

pub async fn create(Authenticated(_admin): Authenticated<Admin>, request: Request) -> laravel::Result<Response> {
    let form = json!({ "id": 0, "code": "", "name": "", "description": "", "price_monthly": "", "price_yearly": "",
                       "sort_order": "0", "active": true, "default": false, "limits": {}, "allows": {} });
    Ok(render(&request, form, Errors::new(), 200))
}

pub async fn edit(
    Authenticated(_admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    request: Request,
) -> laravel::Result<Response> {
    let plan = find(id).await?;
    let ent = plans::entitlements(Some(&plan));
    let limits: BTreeMap<_, _> = ent
        .limits
        .iter()
        .map(|(key, value)| (key.clone(), value.to_string()))
        .collect();
    let allows: BTreeMap<_, _> = ent
        .allows
        .iter()
        .map(|(key, value)| (key.clone(), if *value { "yes" } else { "no" }))
        .collect();
    let form = json!({
        "id": plan.id, "code": plan.code, "name": plan.name, "description": plan.description.clone().unwrap_or_default(),
        "price_monthly": plan.price_monthly.to_string(), "price_yearly": plan.price_yearly.to_string(),
        "sort_order": plan.sort_order.to_string(), "active": plan.is_active, "default": plan.is_default,
        "limits": limits, "allows": allows,
    });
    Ok(render(&request, form, Errors::new(), 200))
}

#[laravel::input]
#[validate(authenticated)]
pub struct PlanForm {
    code: Option<String>,
    name: Option<String>,
    description: Option<String>,
    price_monthly: Option<String>,
    price_yearly: Option<String>,
    sort_order: Option<String>,
    is_active: Option<String>,
    is_default: Option<String>,
    limit_team_invites: Option<String>,
    limit_api_tokens: Option<String>,
    limit_api_team_rate_per_minute: Option<String>,
    limit_notes: Option<String>,
    limit_open_tasks: Option<String>,
    limit_reminders: Option<String>,
    allow_invitations: Option<String>,
    allow_api: Option<String>,
    allow_app_notes: Option<String>,
    allow_app_tasks: Option<String>,
    allow_app_reminders: Option<String>,
}

impl PlanForm {
    /// The entitlement fields by form name (`limit_<key>`, `allow_<key>`).
    fn extra(&self, name: &str) -> Option<&str> {
        match name {
            "limit_team_invites" => self.limit_team_invites.as_deref(),
            "limit_api_tokens" => self.limit_api_tokens.as_deref(),
            "limit_api_team_rate_per_minute" => self.limit_api_team_rate_per_minute.as_deref(),
            "limit_notes" => self.limit_notes.as_deref(),
            "limit_open_tasks" => self.limit_open_tasks.as_deref(),
            "limit_reminders" => self.limit_reminders.as_deref(),
            "allow_invitations" => self.allow_invitations.as_deref(),
            "allow_api" => self.allow_api.as_deref(),
            "allow_app_notes" => self.allow_app_notes.as_deref(),
            "allow_app_tasks" => self.allow_app_tasks.as_deref(),
            "allow_app_reminders" => self.allow_app_reminders.as_deref(),
            _ => None,
        }
    }
}

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<PlanForm>,
) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    save(&request, &admin, form, None).await
}

pub async fn update(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    input: ValidRequest<PlanForm>,
) -> laravel::Result<Response> {
    let plan = find(id).await?;
    let (form, request) = input.into_parts();
    save(&request, &admin, form, Some(&plan)).await
}

type Errors = BTreeMap<String, &'static str>;

async fn save(request: &Request, admin: &Admin, form: PlanForm, plan: Option<&Plan>) -> laravel::Result<Response> {
    let (input, mut errors) = read(&form);
    for (field, key) in plans::validate_plan(&input, plan).await? {
        errors.insert(field, key);
    }
    if !errors.is_empty() {
        return Ok(render(request, posted(&form, plan), errors, 422));
    }
    let id = plans::save_plan(&input, plan).await?;
    let action = if plan.is_some() {
        "admin.plan_updated"
    } else {
        "admin.plan_created"
    };
    let code = plan.map_or_else(|| input.code.trim().to_string(), |plan| plan.code.clone());
    let entry = activity::Entry {
        action,
        subject_type: "plan",
        subject_id: id,
        team_id: None,
        properties: Some(json!({ "code": code })),
    };
    activity::log_admin(request, admin.id, entry).await;
    request.session()?.flash("flash.success", "billing.admin.plan_saved");
    Ok(htmx::location(request, "/admin/billing/plans"))
}

fn read(form: &PlanForm) -> (plans::PlanInput, Errors) {
    let mut errors = Errors::new();
    let mut number = |field: &str, raw: &Option<String>| -> u64 {
        let raw = raw.as_deref().unwrap_or_default().trim().replace('.', "");
        if raw.is_empty() {
            return 0;
        }
        raw.parse().unwrap_or_else(|_| {
            errors.insert(field.into(), "billing.errors.price");
            0
        })
    };
    let price_monthly = number("price_monthly", &form.price_monthly);
    let price_yearly = number("price_yearly", &form.price_yearly);
    let mut ent = plans::Entitlements::default();
    for key in plans::LIMIT_KEYS {
        let raw = form.extra(&format!("limit_{key}")).map(str::trim).unwrap_or_default();
        if !raw.is_empty() {
            let value = raw.parse().unwrap_or_else(|_| {
                errors.insert(format!("limit_{key}"), "billing.errors.limit");
                0
            });
            ent.limits.insert(key.to_string(), value);
        }
    }
    for key in entitlements::TEAM_CAPABILITIES {
        match form.extra(&format!("allow_{key}")) {
            Some("yes") => ent.allows.insert(key.to_string(), true),
            Some("no") => ent.allows.insert(key.to_string(), false),
            _ => None,
        };
    }
    let input = plans::PlanInput {
        code: form.code.clone().unwrap_or_default(),
        name: form.name.clone().unwrap_or_default(),
        description: form.description.clone().unwrap_or_default(),
        price_monthly,
        price_yearly,
        sort_order: form
            .sort_order
            .as_deref()
            .unwrap_or_default()
            .trim()
            .parse()
            .unwrap_or(0),
        active: form.is_active.as_deref() == Some("true"),
        default: form.is_default.as_deref() == Some("true"),
        entitlements: ent,
    };
    (input, errors)
}

fn posted(form: &PlanForm, plan: Option<&Plan>) -> Value {
    let limits: BTreeMap<_, _> = plans::LIMIT_KEYS
        .iter()
        .map(|key| {
            (
                key.to_string(),
                form.extra(&format!("limit_{key}")).unwrap_or_default().to_string(),
            )
        })
        .collect();
    let allows: BTreeMap<_, _> = entitlements::TEAM_CAPABILITIES
        .iter()
        .map(|key| {
            (
                key.to_string(),
                form.extra(&format!("allow_{key}")).unwrap_or_default().to_string(),
            )
        })
        .collect();
    json!({
        "id": plan.map_or(0, |plan| plan.id),
        "code": plan.map_or_else(|| form.code.clone().unwrap_or_default(), |plan| plan.code.clone()),
        "name": form.name, "description": form.description, "price_monthly": form.price_monthly,
        "price_yearly": form.price_yearly, "sort_order": form.sort_order,
        "active": form.is_active.as_deref() == Some("true"), "default": form.is_default.as_deref() == Some("true"),
        "limits": limits, "allows": allows,
    })
}

/// The form alone for the modal (htmx), or on a page of its own.
fn render(request: &Request, form: Value, errors: Errors, status: u16) -> Response {
    let template = if htmx::is_htmx(request) {
        "admin.billing.plan_form"
    } else {
        "admin.billing.plan_edit"
    };
    let mut response = view(
        template,
        data! { form, errors, limit_keys => plans::LIMIT_KEYS, capabilities => entitlements::TEAM_CAPABILITIES },
    )
    .into_response();
    *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
    response
}

async fn find(id: u64) -> laravel::Result<Plan> {
    match Plan::find(id).await? {
        Some(plan) => Ok(plan),
        None => laravel::abort!(404),
    }
}
