//! Plans teams subscribe to and the payment channels invoices are paid
//! through.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use laravel::db::{self, col, values};
use laravel::model::create;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::models::{PaymentChannel, Plan};
use crate::services::entitlements::{
    LIMIT_API_TEAM_RATE, LIMIT_API_TOKENS, LIMIT_NOTES, LIMIT_OPEN_TASKS, LIMIT_REMINDERS, LIMIT_TEAM_INVITES,
};
use crate::services::payment_gateways::{self, Gateway};
use crate::support::images;

pub type Errors = BTreeMap<String, &'static str>;

pub const MONTHLY: &str = "monthly";
pub const YEARLY: &str = "yearly";
pub const TRIAL: &str = "trial";

/// The limits a plan can set.
pub const LIMIT_KEYS: [&str; 6] = [
    LIMIT_TEAM_INVITES,
    LIMIT_API_TOKENS,
    LIMIT_API_TEAM_RATE,
    LIMIT_NOTES,
    LIMIT_OPEN_TASKS,
    LIMIT_REMINDERS,
];

/// What a plan grants; keys it leaves out fall back to the admin defaults.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Entitlements {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub limits: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub allows: BTreeMap<String, bool>,
}

pub fn price(plan: &Plan, period: &str) -> u64 {
    if period == YEARLY {
        plan.price_yearly
    } else {
        plan.price_monthly
    }
}

pub fn entitlements(plan: Option<&Plan>) -> Entitlements {
    plan.and_then(|plan| plan.entitlements.as_deref())
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default()
}

/// "Rp 150.000".
pub fn idr(amount: u64) -> String {
    let digits = amount.to_string();
    let mut out = String::from("Rp ");
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}

// ------------------------------------------------------------------ plans

pub struct PlanInput {
    pub code: String,
    pub name: String,
    pub description: String,
    pub price_monthly: u64,
    pub price_yearly: u64,
    pub sort_order: i64,
    pub active: bool,
    pub default: bool,
    pub entitlements: Entitlements,
}

static PLAN_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9_-]{1,49}$").unwrap());

/// Plans members can buy: active, priced and not the default.
pub async fn for_sale() -> laravel::Result<Vec<Plan>> {
    Ok(Plan::query()
        .filter(Plan::is_active.eq(true) & Plan::is_default.eq(false))
        .order_by(Plan::sort_order)
        .order_by(Plan::id)
        .get()
        .await?
        .into_iter()
        .filter(|plan| plan.price_monthly > 0 || plan.price_yearly > 0)
        .collect())
}

pub async fn default_plan() -> laravel::Result<Option<Plan>> {
    Plan::first_where(Plan::is_default.eq(true)).await
}

/// Teams on the plan now (not ended by an admin).
/// Live subscriptions per plan, for the plans given, in one query.
pub async fn subscribers(plan_ids: &[u64]) -> laravel::Result<HashMap<u64, i64>> {
    let counts: Vec<(u64, i64)> = db::table("subscriptions")
        .select(("plan_id", col("*").count().alias("subscribers")))
        .filter(col("plan_id").is_in(plan_ids))
        .filter(col("canceled_at").is_null())
        .group_by(["plan_id"])
        .get()
        .await?;
    Ok(counts.into_iter().collect())
}

pub async fn validate_plan(input: &PlanInput, existing: Option<&Plan>) -> laravel::Result<Errors> {
    let mut errors = Errors::new();
    if existing.is_none() {
        let code = input.code.trim();
        if !PLAN_CODE.is_match(code) {
            errors.insert("code".into(), "billing.errors.code_format");
        } else if Plan::query().filter(Plan::code.eq(code)).exists().await? {
            errors.insert("code".into(), "billing.errors.code_taken");
        }
    }
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        errors.insert("name".into(), "billing.errors.name");
    }
    if input.description.chars().count() > 500 {
        errors.insert("description".into(), "billing.errors.description");
    }
    if input.price_monthly > 1_000_000_000 || input.price_yearly > 10_000_000_000 {
        errors.insert("price_monthly".into(), "billing.errors.price");
    }
    if input.default && (input.price_monthly > 0 || input.price_yearly > 0) {
        errors.insert("is_default".into(), "billing.errors.default_free");
    }
    if input.default && !input.active {
        errors.insert("is_default".into(), "billing.errors.default_active");
    }
    if !input.default && input.active && input.price_monthly == 0 && input.price_yearly == 0 {
        errors.insert("price_monthly".into(), "billing.errors.price_required");
    }
    for (key, value) in &input.entitlements.limits {
        if !(0..=1_000_000).contains(value) {
            errors.insert(format!("limit_{key}"), "billing.errors.limit");
        }
    }
    Ok(errors)
}

/// Creates (`existing` None) or updates a plan; one default plan at most.
pub async fn save_plan(input: &PlanInput, existing: Option<&Plan>) -> laravel::Result<u64> {
    let description = Some(input.description.trim().to_string()).filter(|text| !text.is_empty());
    let entitlements = (input.entitlements != Entitlements::default())
        .then(|| serde_json::to_string(&input.entitlements))
        .transpose()?;
    let code = input.code.trim().to_string();
    let name = input.name.trim().to_string();
    let (monthly, yearly, sort, active, default) = (
        input.price_monthly,
        input.price_yearly,
        input.sort_order,
        input.active,
        input.default,
    );
    let existing_id = existing.map(|plan| plan.id);
    db::transaction(async |_| {
        if default {
            // Two saves marking different plans default run one after the
            // other, so the second clears the first.
            db::table("plans").lock_for_update().pluck::<u64>("id").await?;
        }
        let id = match existing_id {
            Some(id) => {
                db::table("plans")
                    .filter(col("id").eq(id))
                    .update(values! {
                        name: &name, description: &description, price_monthly: monthly, price_yearly: yearly,
                        sort_order: sort, is_active: active, is_default: default, entitlements: &entitlements,
                        updated_at: laravel::now().timestamp(),
                    })
                    .await?;
                id
            }
            None => {
                create!(Plan {
                    code: &code,
                    name: &name,
                    description: description.clone(),
                    price_monthly: monthly,
                    price_yearly: yearly,
                    sort_order: sort as i32,
                    is_active: active,
                    is_default: default,
                    entitlements: entitlements.clone()
                })
                .await?
                .id
            }
        };
        if default {
            db::table("plans")
                .filter(col("is_default").eq(true) & col("id").ne(id))
                .update(values! { is_default: false })
                .await?;
        }
        Ok::<_, laravel::Error>(id)
    })
    .await
}

// --------------------------------------------------------------- channels

pub struct ChannelInput {
    pub code: String,
    pub name: String,
    pub description: String,
    pub group: String,
    pub gateway: String,
    pub gateway_code: String,
    pub fee_flat: u64,
    pub fee_percent: String,
    pub fee_min: u64,
    pub fee_max: u64,
    pub min_amount: u64,
    pub max_amount: u64,
    pub expiry_min: i64,
    pub expiry_max: i64,
    pub icon: String,
    pub icon_upload: Option<Vec<u8>>,
    pub sort_order: i64,
    pub active: bool,
}

static CHANNEL_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z0-9][A-Z0-9_]{1,39}$").unwrap());
static CHANNEL_PERCENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,2}(\.\d{1,2})?$").unwrap());
const ICON_MAX_BYTES: usize = 100 << 10;

pub fn accepts(channel: &PaymentChannel, amount: u64) -> bool {
    (channel.min_amount == 0 || amount >= channel.min_amount)
        && (channel.max_amount == 0 || amount <= channel.max_amount)
}

/// The customer fee as text: "Rp 4.000 + 0.70%", "" when free.
pub fn fee(channel: &PaymentChannel) -> String {
    let percent = channel.fee_percent.trim();
    let has_percent = !percent.is_empty() && !percent.trim_matches(['0', '.']).is_empty();
    match (channel.fee_flat > 0, has_percent) {
        (true, true) => format!("{} + {percent}%", idr(channel.fee_flat)),
        (true, false) => idr(channel.fee_flat),
        (false, true) => format!("{percent}%"),
        _ => String::new(),
    }
}

/// Active channels of configured gateways that take this amount.
pub async fn payable(amount: u64) -> laravel::Result<Vec<PaymentChannel>> {
    let configured = payment_gateways::configured().await?;
    Ok(PaymentChannel::query()
        .filter(PaymentChannel::is_active.eq(true))
        .order_by(PaymentChannel::sort_order)
        .order_by(PaymentChannel::code)
        .get()
        .await?
        .into_iter()
        .filter(|row| Gateway::find(&row.gateway).is_some_and(|gateway| configured.contains(&gateway)))
        .filter(|row| accepts(row, amount))
        .collect())
}

pub async fn find_channel_by_code(code: &str) -> laravel::Result<Option<PaymentChannel>> {
    PaymentChannel::first_where(PaymentChannel::code.eq(code.trim().to_uppercase())).await
}

pub const CHANNEL_GROUPS: [&str; 7] = [
    "Virtual Account",
    "Bank Transfer",
    "QRIS",
    "E-Wallet",
    "Convenience Store",
    "Crypto",
    "Other",
];

fn imported_channel_group(group: &str) -> &str {
    let group = group.trim();
    if group.eq_ignore_ascii_case("Bank") {
        return "Bank Transfer";
    }
    if group.eq_ignore_ascii_case("E-Wallets") {
        return "E-Wallet";
    }
    CHANNEL_GROUPS
        .into_iter()
        .find(|name| name.eq_ignore_ascii_case(group))
        .unwrap_or("Other")
}

pub async fn validate_channel(input: &ChannelInput, existing: Option<&PaymentChannel>) -> laravel::Result<Errors> {
    let mut errors = Errors::new();
    let code = existing.map_or_else(|| input.code.trim().to_uppercase(), |row| row.code.clone());
    if !CHANNEL_CODE.is_match(&code) {
        errors.insert("code".into(), "billing.errors.channel_code");
    } else {
        let taken = PaymentChannel::query()
            .filter(PaymentChannel::code.eq(&code))
            .filter(existing.map(|row| PaymentChannel::id.ne(row.id)))
            .exists()
            .await?;
        if taken {
            errors.insert("code".into(), "billing.errors.channel_code_taken");
        }
    }
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        errors.insert("name".into(), "billing.errors.name");
    }
    if input.description.chars().count() > 500 {
        errors.insert("description".into(), "billing.errors.description");
    }
    if !CHANNEL_GROUPS.contains(&input.group.trim()) {
        errors.insert("group".into(), "billing.errors.channel_group");
    }
    if Gateway::find(&input.gateway).is_none() {
        errors.insert("gateway".into(), "billing.errors.channel_gateway");
    }
    let gateway_code = input.gateway_code.trim();
    if gateway_code.is_empty() || gateway_code.len() > 60 {
        errors.insert("gateway_code".into(), "billing.errors.channel_gateway_code");
    }
    let percent = input.fee_percent.trim();
    if !percent.is_empty() && !CHANNEL_PERCENT.is_match(percent) {
        errors.insert("fee_percent".into(), "billing.errors.channel_percent");
    }
    if input.fee_max > 0 && input.fee_min > input.fee_max {
        errors.insert("fee_max".into(), "billing.errors.channel_limits");
    }
    if input.max_amount > 0 && input.min_amount > input.max_amount {
        errors.insert("max_amount".into(), "billing.errors.channel_limits");
    }
    let minutes = 0..=10080;
    if !minutes.contains(&input.expiry_min) || !minutes.contains(&input.expiry_max) {
        errors.insert("expiry_max".into(), "billing.errors.channel_expiry");
    } else if input.expiry_max > 0 && input.expiry_min > input.expiry_max {
        errors.insert("expiry_max".into(), "billing.errors.channel_limits");
    }
    if let Some(upload) = &input.icon_upload {
        if images::sniff(upload, ICON_MAX_BYTES).is_err() {
            errors.insert("icon".into(), "billing.errors.channel_icon_file");
        }
    } else {
        let icon = input.icon.trim();
        if !icon.is_empty() && !icon.starts_with("data:image/") {
            let https_host = icon
                .strip_prefix("https://")
                .and_then(|rest| rest.split(['/', '?', '#']).next())
                .is_some_and(|host| !host.is_empty());
            if !https_host || icon.len() > 500 || icon.chars().any(char::is_whitespace) {
                errors.insert("icon".into(), "billing.errors.channel_icon");
            }
        }
    }
    Ok(errors)
}

/// Creates (`existing` None) or updates a channel; the code is fixed once created.
pub async fn save_channel(input: &ChannelInput, existing: Option<&PaymentChannel>) -> laravel::Result<u64> {
    let description = Some(input.description.trim().to_string()).filter(|text| !text.is_empty());
    let icon = match &input.icon_upload {
        Some(upload) => {
            let mime = images::sniff(upload, ICON_MAX_BYTES).unwrap_or("image/png");
            Some(format!("data:{mime};base64,{}", STANDARD.encode(upload)))
        }
        None => Some(input.icon.trim().to_string()).filter(|icon| !icon.is_empty()),
    };
    let percent = Some(input.fee_percent.trim())
        .filter(|p| !p.is_empty())
        .unwrap_or("0")
        .to_string();
    let (name, group, gateway_code) = (input.name.trim(), input.group.trim(), input.gateway_code.trim());
    if let Some(row) = existing {
        db::table("payment_channels")
            .filter(col("id").eq(row.id))
            .update(values! {
                name: name, description: &description, group_name: group, gateway: &input.gateway,
                gateway_code: gateway_code, fee_flat: input.fee_flat, fee_percent: &percent,
                fee_min: input.fee_min, fee_max: input.fee_max, min_amount: input.min_amount,
                max_amount: input.max_amount, expiry_min: input.expiry_min, expiry_max: input.expiry_max,
                icon: &icon, sort_order: input.sort_order, is_active: input.active,
                updated_at: laravel::now().timestamp(),
            })
            .await?;
        return Ok(row.id);
    }
    Ok(create!(PaymentChannel {
        code: input.code.trim().to_uppercase(),
        name: name,
        description: description,
        group_name: group,
        gateway: &input.gateway,
        gateway_code: gateway_code,
        fee_flat: input.fee_flat,
        fee_percent: percent,
        fee_min: input.fee_min,
        fee_max: input.fee_max,
        min_amount: input.min_amount,
        max_amount: input.max_amount,
        expiry_min: input.expiry_min as i32,
        expiry_max: input.expiry_max as i32,
        icon: icon,
        sort_order: input.sort_order as i32,
        is_active: input.active
    })
    .await?
    .id)
}

/// Adds the gateway's channels that are not here yet; returns how many.
pub async fn import_channels(gateway: Gateway) -> laravel::Result<Result<u64, payment_gateways::Error>> {
    let channels = match gateway.channels().await? {
        Ok(channels) => channels,
        Err(error) => return Ok(Err(error)),
    };
    let mut created = 0;
    for (i, channel) in channels.into_iter().enumerate() {
        if find_channel_by_code(&channel.code).await?.is_some() {
            continue;
        }
        let mut input = ChannelInput {
            code: channel.code.clone(),
            name: channel.name,
            description: String::new(),
            group: imported_channel_group(&channel.group).to_owned(),
            gateway: gateway.name().into(),
            gateway_code: channel.code,
            fee_flat: channel.fee_flat,
            fee_percent: channel.fee_percent,
            fee_min: 0,
            fee_max: 0,
            min_amount: channel.min_amount,
            max_amount: channel.max_amount,
            expiry_min: 0,
            expiry_max: 0,
            icon: channel.icon,
            icon_upload: None,
            sort_order: 100 + i as i64,
            active: true,
        };
        if !validate_channel(&input, None).await?.is_empty() {
            input.icon.clear(); // keep the channel, drop an unusable icon
            if !validate_channel(&input, None).await?.is_empty() {
                continue;
            }
        }
        if save_channel(&input, None).await.is_ok() {
            created += 1;
        }
    }
    Ok(Ok(created))
}

#[cfg(test)]
mod tests {
    use super::idr;

    #[test]
    fn rupiah_uses_dots() {
        assert_eq!(idr(0), "Rp 0");
        assert_eq!(idr(150_000), "Rp 150.000");
        assert_eq!(idr(1_234_567), "Rp 1.234.567");
    }
}
