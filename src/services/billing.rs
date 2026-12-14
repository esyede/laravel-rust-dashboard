//! Team subscriptions: trial, checkout, invoices, gateway payments and the
//! billing heartbeat. Only the team owner manages billing.

use laravel::db::{self, col, values};
use laravel::model::create;
use laravel::time::{SignedDuration, Timestamp, ToSpan};
use rand::RngCore;
use serde_json::json;

use crate::models::{Invoice, PaymentChannel, PaymentEvent, Plan, Subscription, Team, User};
use crate::services::mail;
use crate::services::notifications::notify;
use crate::services::payment_gateways::{self, Gateway, PaymentRequest, PaymentUpdate};
use crate::services::plans::{self, MONTHLY, TRIAL, YEARLY};
use crate::services::settings::Settings;

pub const FREE: &str = "free";
pub const TRIALING: &str = "trialing";
pub const ACTIVE: &str = "active";
pub const GRACE: &str = "grace";

pub const UNPAID: &str = "unpaid";
pub const PAID: &str = "paid";
pub const EXPIRED: &str = "expired";
pub const CANCELED: &str = "canceled";
pub const NEW: &str = "new";
pub const RENEWAL: &str = "renewal";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("billing.errors.forbidden")]
    Forbidden,
    #[error("billing.errors.plan_unavailable")]
    Plan,
    #[error("billing.errors.trial_used")]
    TrialUsed,
    #[error("billing.errors.invoice_closed")]
    Invoice,
    #[error("billing.errors.channel")]
    Channel,
    #[error("billing.errors.too_many_attempts")]
    Attempts,
    #[error("billing.errors.not_subscribed")]
    NotSubscribed,
    #[error("billing.errors.gateway")]
    Gateway(payment_gateways::Error),
}

/// Why a callback was refused.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CallbackError {
    #[error("billing.callback_signature")]
    Signature,
    #[error("billing.callback_unknown")]
    Unknown,
    #[error("billing.callback_amount")]
    Amount,
    #[error("billing.callback_invalid")]
    Invalid,
}

/// Where a `payment_events` row came from.
pub const CALLBACK: &str = "callback";
pub const SYNC: &str = "sync";
pub const CHECKOUT: &str = "checkout";
pub const ADMIN: &str = "admin";

/// What billing made of a payment event (`payment_events.outcome`).
pub mod outcome {
    /// A checkout opened a payment at the gateway.
    pub const OPENED: &str = "opened";
    pub const PAID: &str = "paid";
    /// A closed invoice was paid after a newer one: the plan stays, refund it.
    pub const SUPERSEDED: &str = "superseded";
    /// Already paid by another payment: refund this one.
    pub const DUPLICATE: &str = "duplicate";
    /// The payment that already paid the invoice, reported again.
    pub const REPEATED: &str = "repeated";
    pub const PENDING: &str = "pending";
    /// Expired or failed at the gateway.
    pub const CLOSED: &str = "closed";
    pub const REFUNDED: &str = "refunded";
    pub const IGNORED: &str = "ignored";
    pub const UNKNOWN: &str = "unknown";
    pub const AMOUNT: &str = "amount";
    pub const SIGNATURE: &str = "signature";
    pub const INVALID: &str = "invalid";
    /// The gateway or the server failed.
    pub const FAILED: &str = "failed";
}

/// Enough of a gateway's answer to explain a dispute, not a whole flood.
const PAYLOAD_MAX: usize = 16 * 1024;
/// Anyone can send a forged callback: keep less of it.
const FORGED_PAYLOAD_MAX: usize = 2 * 1024;

fn clip(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// A `payment_events` row being put together.
struct Record {
    gateway: String,
    source: &'static str,
    invoice_id: Option<u64>,
    reference: Option<String>,
    merchant_ref: Option<String>,
    status: Option<String>,
    total_amount: u64,
    outcome: &'static str,
    message: Option<String>,
    ip: Option<String>,
    payload: Option<String>,
}

impl Record {
    fn new(gateway: &str, source: &'static str) -> Self {
        Self {
            gateway: gateway.to_string(),
            source,
            invoice_id: None,
            reference: None,
            merchant_ref: None,
            status: None,
            total_amount: 0,
            outcome: outcome::FAILED,
            message: None,
            ip: None,
            payload: None,
        }
    }

    fn describe(&mut self, update: &PaymentUpdate) {
        let optional = |text: &str| Some(text.to_string()).filter(|text| !text.is_empty());
        self.reference = optional(&update.reference).or(self.reference.take());
        self.merchant_ref = optional(&update.merchant_ref);
        self.status = optional(&update.status);
        self.total_amount = update.total_amount;
    }

    /// Failures are logged, never surfaced: the payment was already handled.
    async fn save(self) {
        let saved = create!(PaymentEvent {
            gateway: clip(&self.gateway, 30),
            source: self.source,
            invoice_id: self.invoice_id,
            reference: self.reference.map(|text| clip(&text, 100)),
            merchant_ref: self.merchant_ref.map(|text| clip(&text, 60)),
            status: self.status.map(|text| clip(&text, 20)),
            total_amount: self.total_amount,
            outcome: self.outcome,
            message: self.message.map(|text| clip(&text, 255)),
            ip: self.ip.map(|text| clip(&text, 45)),
            payload: self.payload,
            created_at: now()
        })
        .await;
        if let Err(error) = saved {
            tracing::error!(%error, "payment event not recorded");
        }
    }
}

fn now() -> Timestamp {
    laravel::now().timestamp()
}

fn days(n: i64) -> SignedDuration {
    SignedDuration::from_hours(24 * n)
}

async fn setting_days(key: &str) -> laravel::Result<i64> {
    Ok(Settings::load().await?.int(&format!("billing.{key}")))
}

/// free, trialing, active or grace (paid period over, renewal still open).
pub fn state(sub: Option<&Subscription>, grace_days: i64) -> &'static str {
    let Some(sub) = sub else { return FREE };
    let (Some(ends), None) = (sub.ends_at, sub.canceled_at) else {
        return FREE;
    };
    let now = now();
    if now < ends {
        return if sub.period == TRIAL { TRIALING } else { ACTIVE };
    }
    if sub.period != TRIAL && !sub.cancel_at_period_end && now < ends + days(grace_days) {
        return GRACE;
    }
    FREE
}

/// Where a team stands, for the billing page and entitlements.
pub struct Status {
    pub state: &'static str,
    /// The effective plan (None: no default plan exists).
    pub plan: Option<Plan>,
    pub subscription: Option<Subscription>,
    /// A scheduled downgrade.
    pub next_plan: Option<Plan>,
    pub grace_ends_at: Option<Timestamp>,
    pub trial_days: i64,
    pub trial_used: bool,
}

impl Status {
    pub fn can_trial(&self) -> bool {
        self.trial_days > 0 && !self.trial_used && self.state == FREE
    }
}

pub async fn subscription_of(team_id: u64) -> laravel::Result<Option<Subscription>> {
    Subscription::first_where(Subscription::team_id.eq(team_id)).await
}

async fn owner_used_trial(team: &Team) -> laravel::Result<bool> {
    Ok(User::find(team.owner_id)
        .await?
        .is_some_and(|owner| owner.trial_used_at.is_some()))
}

/// The plan that governs the team now, by the same rules as `status`: the
/// subscription's while it is not free, else the default plan.
pub async fn plan_of(team_id: u64) -> laravel::Result<Option<Plan>> {
    let grace = Settings::load().await?.int("billing.grace_days");
    let sub = subscription_of(team_id).await?;
    if let Some(sub) = &sub
        && state(Some(sub), grace) != FREE
        && let Some(plan) = Plan::find(sub.plan_id).await?
    {
        return Ok(Some(plan));
    }
    plans::default_plan().await
}

pub async fn status(team: &Team) -> laravel::Result<Status> {
    let settings = Settings::load().await?;
    let grace = settings.int("billing.grace_days");
    let sub = subscription_of(team.id).await?;
    let state = state(sub.as_ref(), grace);
    let trial_days = settings.int("billing.trial_days");
    let mut trial_used = false;
    if trial_days > 0 && sub.as_ref().is_none_or(|sub| sub.trial_used_at.is_none()) {
        trial_used = owner_used_trial(team).await?;
    }
    let mut out = Status {
        state,
        plan: None,
        subscription: None,
        next_plan: None,
        grace_ends_at: None,
        trial_days,
        trial_used,
    };
    if let Some(sub) = &sub {
        out.trial_used |= sub.trial_used_at.is_some();
        if let Some(ends) = sub.ends_at
            && sub.period != TRIAL
            && !sub.cancel_at_period_end
        {
            out.grace_ends_at = Some(ends + days(grace));
        }
        if let Some(next) = sub.next_plan_id {
            out.next_plan = Plan::find(next).await?;
        }
        if state != FREE {
            out.plan = Plan::find(sub.plan_id).await?;
        }
    }
    if out.plan.is_none() {
        out.plan = plans::default_plan().await?;
    }
    out.subscription = sub;
    Ok(out)
}

fn owner(actor: &User, team: &Team) -> Result<(), Error> {
    if team.owner_id == actor.id {
        Ok(())
    } else {
        Err(Error::Forbidden)
    }
}

/// One period after `start`, kept on the anchor day where the month allows.
pub fn period_end(start: Timestamp, period: &str, anchor_day: i8) -> laravel::Result<Timestamp> {
    let start = start.in_tz("UTC")?;
    let end = if period == YEARLY {
        start.checked_add(1.year())?
    } else {
        start.checked_add(1.month())?
    };
    let date = end.date();
    if anchor_day > date.day() {
        let day = anchor_day.min(date.days_in_month());
        return Ok(end.with().day(day).build()?.timestamp());
    }
    Ok(end.timestamp())
}

fn monthly_equivalent(plan: &Plan, period: &str) -> u64 {
    if period == YEARLY {
        plan.price_yearly / 12
    } else {
        plan.price_monthly
    }
}

async fn sellable(plan_id: u64) -> laravel::Result<Result<Plan, Error>> {
    Ok(match Plan::find(plan_id).await? {
        Some(plan) if plan.is_active && !plan.is_default && (plan.price_monthly > 0 || plan.price_yearly > 0) => {
            Ok(plan)
        }
        _ => Err(Error::Plan),
    })
}

/// The fields a period change rewrites.
struct Period {
    plan_id: u64,
    period: String,
    starts_at: Option<Timestamp>,
    ends_at: Option<Timestamp>,
    trial_used_at: Option<Timestamp>,
}

/// Stores the team's subscription row with a fresh period (no downgrade,
/// reminder or end pending).
async fn write_period(team_id: u64, existing: Option<&Subscription>, period: Period) -> laravel::Result<()> {
    match existing {
        Some(sub) => {
            db::table("subscriptions")
                .filter(col("id").eq(sub.id))
                .update(values! {
                    plan_id: period.plan_id, period: &period.period, starts_at: period.starts_at,
                    ends_at: period.ends_at, trial_used_at: period.trial_used_at.or(sub.trial_used_at),
                    cancel_at_period_end: false, canceled_at: None::<Timestamp>,
                    next_plan_id: None::<u64>, next_period: None::<String>, reminder_stage: 0,
                    ended_notified_at: None::<Timestamp>, updated_at: now(),
                })
                .await?;
        }
        None => {
            create!(Subscription {
                team_id: team_id,
                plan_id: period.plan_id,
                period: period.period,
                starts_at: period.starts_at,
                ends_at: period.ends_at,
                trial_used_at: period.trial_used_at
            })
            .await?;
        }
    }
    Ok(())
}

/// The team's subscription under lock. The team row is locked first, every
/// time: a team without a subscription waits on the same lock as one with
/// it, and every billing writer takes the two in the same order.
async fn locked_subscription(team_id: u64) -> laravel::Result<Option<Subscription>> {
    db::table("teams")
        .filter(col("id").eq(team_id))
        .lock_for_update()
        .value::<u64>("id")
        .await?;
    Subscription::query()
        .filter(Subscription::team_id.eq(team_id))
        .lock_for_update()
        .first()
        .await
}

pub async fn start_trial(actor: &User, team: &Team, plan_id: u64) -> laravel::Result<Result<(), Error>> {
    if let Err(error) = owner(actor, team) {
        return Ok(Err(error));
    }
    let plan = match sellable(plan_id).await? {
        Ok(plan) => plan,
        Err(error) => return Ok(Err(error)),
    };
    let (grace, trial_days) = (setting_days("grace_days").await?, setting_days("trial_days").await?);
    let (team_id, owner_id) = (team.id, team.owner_id);
    let started = db::transaction(async |_| {
        let sub = locked_subscription(team_id).await?;
        let used = sub.as_ref().is_some_and(|sub| sub.trial_used_at.is_some());
        if trial_days <= 0 || used || state(sub.as_ref(), grace) != FREE {
            return Ok::<_, laravel::Error>(false);
        }
        let now = now();
        // One trial per owner across all their teams: the claim and the grant
        // commit together.
        let claimed = db::table("users")
            .filter(col("id").eq(owner_id) & col("trial_used_at").is_null())
            .update(values! { trial_used_at: now })
            .await?;
        if claimed == 0 {
            return Ok(false);
        }
        let period = Period {
            plan_id: plan.id,
            period: TRIAL.into(),
            starts_at: Some(now),
            ends_at: Some(now + days(trial_days)),
            trial_used_at: Some(now),
        };
        write_period(team_id, sub.as_ref(), period).await?;
        Ok(true)
    })
    .await?;
    if !started {
        return Ok(Err(Error::TrialUsed));
    }
    Ok(Ok(()))
}

/// Opens an invoice for the plan (or reuses the open one). A cheaper plan
/// while paid schedules a downgrade at period end instead: `Ok(None)`.
pub async fn checkout(
    actor: &User,
    team: &Team,
    plan_id: u64,
    period: &str,
) -> laravel::Result<Result<Option<Invoice>, Error>> {
    if let Err(error) = owner(actor, team) {
        return Ok(Err(error));
    }
    if period != MONTHLY && period != YEARLY {
        return Ok(Err(Error::Plan));
    }
    let plan = match sellable(plan_id).await? {
        Ok(plan) if plans::price(&plan, period) > 0 => plan,
        _ => return Ok(Err(Error::Plan)),
    };
    let status = status(team).await?;
    let paid = status.state == ACTIVE || status.state == GRACE;
    let sub = status.subscription.as_ref();
    let mut kind = NEW;
    if paid && sub.is_some_and(|sub| sub.plan_id == plan.id) {
        kind = RENEWAL;
    } else if let (true, Some(sub), Some(current)) = (paid, sub, status.plan.as_ref())
        && monthly_equivalent(&plan, period) < monthly_equivalent(current, &sub.period)
    {
        let (team_id, plan_id) = (team.id, plan.id);
        let scheduled = db::transaction(async |_| {
            let Some(locked) = locked_subscription(team_id).await? else {
                return Ok::<_, laravel::Error>(false);
            };
            db::table("subscriptions")
                .filter(col("id").eq(locked.id))
                .update(
                    values! { next_plan_id: plan_id, next_period: period, cancel_at_period_end: false, updated_at: now() },
                )
                .await?;
            Ok(true)
        })
        .await?;
        if !scheduled {
            return Ok(Err(Error::NotSubscribed));
        }
        cancel_open_invoices(team.id, 0).await?;
        return Ok(Ok(None));
    }
    let mut due = now() + days(7);
    if kind == RENEWAL
        && let Some(ends) = sub.and_then(|sub| sub.ends_at)
    {
        due = ends + days(setting_days("grace_days").await?);
        if due < now() {
            due = now() + days(1);
        }
    }
    let (team_id, period, actor_id) = (team.id, period.to_string(), actor.id);
    let invoice = db::transaction(async |_| {
        locked_subscription(team_id).await?;
        if let Some(open) = open_invoice(team_id, None).await?
            && open.plan_id == plan.id
            && open.period == period
            && open.kind == kind
        {
            return Ok::<_, laravel::Error>(open);
        }
        db::table("invoices")
            .filter(col("team_id").eq(team_id) & col("status").eq(UNPAID))
            .update(values! { status: CANCELED, updated_at: now() })
            .await?;
        issue(team_id, &plan, &period, kind, due, Some(actor_id)).await
    })
    .await?;
    Ok(Ok(Some(invoice)))
}

/// Stops (or restarts) the renewal at period end.
pub async fn cancel_renewal(actor: &User, team: &Team, cancel: bool) -> laravel::Result<Result<(), Error>> {
    if let Err(error) = owner(actor, team) {
        return Ok(Err(error));
    }
    let grace = setting_days("grace_days").await?;
    let team_id = team.id;
    let changed = db::transaction(async |_| {
        let sub = locked_subscription(team_id).await?;
        let Some(sub) = sub.filter(|sub| matches!(state(Some(sub), grace), ACTIVE | GRACE)) else {
            return Ok::<_, laravel::Error>(false);
        };
        if cancel {
            db::table("subscriptions")
                .filter(col("id").eq(sub.id))
                .update(values! { cancel_at_period_end: true, next_plan_id: None::<u64>, next_period: None::<String>, updated_at: now() })
                .await?;
        } else {
            db::table("subscriptions")
                .filter(col("id").eq(sub.id))
                .update(values! { cancel_at_period_end: false, updated_at: now() })
                .await?;
        }
        Ok(true)
    })
    .await?;
    if !changed {
        return Ok(Err(Error::NotSubscribed));
    }
    if cancel {
        cancel_open_invoices(team.id, 0).await?;
    }
    Ok(Ok(()))
}

/// A team's invoice by its number, or by its id (links made before invoice
/// URLs carried the number).
pub async fn invoice_of(team: &Team, key: &str) -> laravel::Result<Option<Invoice>> {
    Ok(find_invoice(key).await?.filter(|invoice| invoice.team_id == team.id))
}

/// Any team's invoice by its number or id (the admin panel).
pub async fn find_invoice(key: &str) -> laravel::Result<Option<Invoice>> {
    match key.parse::<u64>() {
        Ok(id) => Invoice::find(id).await,
        Err(_) => Invoice::first_where(Invoice::number.eq(key)).await,
    }
}

pub async fn cancel_invoice(actor: &User, team: &Team, invoice: &Invoice) -> laravel::Result<Result<(), Error>> {
    if let Err(error) = owner(actor, team) {
        return Ok(Err(error));
    }
    if invoice.status != UNPAID {
        return Ok(Err(Error::Invoice));
    }
    cancel_open_invoices(team.id, 0).await?;
    Ok(Ok(()))
}

/// Whether the invoice has an open gateway payment.
pub fn transaction_live(invoice: &Invoice) -> bool {
    invoice.gateway_reference.is_some()
        && invoice.gateway_status.as_deref() == Some(payment_gateways::PENDING)
        && invoice.transaction_expires_at.is_none_or(|at| at > now())
}

pub fn invoice_path(team_id: u64, invoice: &Invoice) -> String {
    format!("/teams/{team_id}/billing/invoices/{}", invoice.number)
}

pub fn absolute(path: &str) -> String {
    format!("{}{path}", laravel::config().app.url.trim_end_matches('/'))
}

pub const MAX_PAYMENT_ATTEMPTS: i32 = 10;

/// Opens a gateway payment for the invoice through the channel.
pub async fn pay(
    actor: &User,
    team: &Team,
    invoice: &Invoice,
    channel_code: &str,
) -> laravel::Result<Result<(), Error>> {
    if let Err(error) = owner(actor, team) {
        return Ok(Err(error));
    }
    if invoice.status != UNPAID {
        return Ok(Err(Error::Invoice));
    }
    let channel: PaymentChannel = match plans::find_channel_by_code(channel_code).await? {
        Some(channel) if channel.is_active && plans::accepts(&channel, invoice.amount) => channel,
        _ => return Ok(Err(Error::Channel)),
    };
    if transaction_live(invoice) && invoice.payment_method.as_deref() == Some(channel.code.as_str()) {
        return Ok(Ok(()));
    }
    // Each attempt opens a real transaction at the gateway; switching methods
    // without end would flood the merchant account.
    if invoice.attempts >= MAX_PAYMENT_ATTEMPTS {
        return Ok(Err(Error::Attempts));
    }
    let Some(gateway) = Gateway::find(&channel.gateway) else {
        return Ok(Err(Error::Channel));
    };
    if !gateway.configured().await? {
        return Ok(Err(Error::Channel));
    }
    let claimed = db::table("invoices")
        .filter(col("id").eq(invoice.id) & col("status").eq(UNPAID) & col("attempts").eq(invoice.attempts))
        .update(values! { attempts: invoice.attempts + 1 })
        .await?;
    if claimed == 0 {
        return Ok(Err(Error::Invoice));
    }
    let merchant_ref = format!("{}-{}", invoice.number, invoice.attempts + 1);
    let name = if actor.name.trim().is_empty() {
        &actor.email
    } else {
        &actor.name
    };
    let item_name = format!("{} ({})", invoice.plan_name, invoice.period);
    let callback = absolute(&gateway.callback_path());
    let return_url = absolute(&invoice_path(team.id, invoice));
    let request = PaymentRequest {
        channel: &channel.gateway_code,
        merchant_ref: &merchant_ref,
        amount: invoice.amount,
        customer_name: name,
        customer_email: &actor.email,
        item_sku: &invoice.period,
        item_name: &item_name,
        callback_url: &callback,
        return_url: &return_url,
        expires_in: channel.expiry_max as i64,
    };
    let mut record = Record::new(gateway.name(), CHECKOUT);
    record.invoice_id = Some(invoice.id);
    record.merchant_ref = Some(merchant_ref.clone());
    record.message = Some(channel.code.clone());
    let payment = match gateway.create_payment(request).await? {
        Ok(payment) => payment,
        Err(error) => {
            tracing::error!(?error, invoice = %invoice.number, "create payment");
            record.message = Some(format!("{}: {error:?}", channel.code));
            record.save().await;
            return Ok(Err(Error::Gateway(error)));
        }
    };
    record.reference = Some(payment.reference.clone());
    record.total_amount = invoice.amount + payment.fee_customer;
    let status = if payment.status.trim().is_empty() {
        payment_gateways::PENDING.to_string()
    } else {
        payment.status
    };
    let optional = |text: String| Some(text).filter(|text| !text.is_empty());
    let expires = (payment.expires_at > 0)
        .then(|| Timestamp::from_second(payment.expires_at))
        .transpose()?;
    record.status = Some(status.clone());
    let recorded = db::table("invoices")
        .filter(col("id").eq(invoice.id) & col("status").eq(UNPAID))
        .update(values! {
            gateway: gateway.name(), gateway_reference: &payment.reference, gateway_merchant_ref: &merchant_ref,
            gateway_status: &status, payment_method: &channel.code, payment_name: &channel.name,
            pay_code: optional(payment.pay_code), checkout_url: optional(payment.checkout_url),
            qr_url: optional(payment.qr_url), fee_customer: payment.fee_customer,
            total_amount: invoice.amount + payment.fee_customer,
            instructions: serde_json::to_string(&payment.instructions)?,
            transaction_expires_at: expires, updated_at: now(),
        })
        .await?;
    if recorded == 0 {
        // Paid or canceled while the gateway answered: its transaction stays
        // open there, and a payment on it still finds the invoice by number.
        tracing::warn!(invoice = %invoice.number, reference = %payment.reference, "payment opened for an invoice no longer unpaid");
        record.outcome = outcome::IGNORED;
        record.save().await;
        return Ok(Err(Error::Invoice));
    }
    record.outcome = outcome::OPENED;
    record.save().await;
    Ok(Ok(()))
}

/// Applies a gateway callback and records it. Errors map to the HTTP answer.
pub async fn handle_callback(
    gateway_name: &str,
    body: &[u8],
    header: impl Fn(&str) -> Option<String>,
    ip: Option<String>,
) -> laravel::Result<Result<(), CallbackError>> {
    let Some(gateway) = Gateway::find(gateway_name) else {
        return Ok(Err(CallbackError::Unknown));
    };
    let parsed = gateway.parse_callback(body, header).await?;
    let mut record = Record::new(gateway_name, CALLBACK);
    record.ip = ip;
    let keep = match parsed {
        Err(payment_gateways::Error::Signature) => FORGED_PAYLOAD_MAX,
        _ => PAYLOAD_MAX,
    };
    record.payload = Some(clip(&String::from_utf8_lossy(body), keep));
    let update = match parsed {
        Ok(Some(update)) => update,
        Ok(None) => {
            record.outcome = outcome::IGNORED;
            record.save().await;
            return Ok(Ok(()));
        }
        Err(payment_gateways::Error::Signature) => {
            record.outcome = outcome::SIGNATURE;
            record.save().await;
            return Ok(Err(CallbackError::Signature));
        }
        Err(error) => {
            tracing::error!(?error, gateway = gateway_name, "callback");
            record.outcome = outcome::INVALID;
            record.message = Some(format!("{error:?}"));
            record.save().await;
            return Ok(Err(CallbackError::Invalid));
        }
    };
    let settled = settle(gateway_name, &update, &mut record).await;
    if let Err(error) = &settled {
        record.outcome = outcome::FAILED;
        record.message = Some(error.to_string());
    }
    record.save().await;
    settled
}

/// Asks the gateway where the invoice's current payment stands and applies
/// the answer as its callback would have: catches a lost callback. Answers
/// what billing made of it (an `outcome`).
pub async fn sync_invoice(invoice: &Invoice) -> laravel::Result<Result<&'static str, Error>> {
    let (Some(gateway), Some(reference)) = (
        invoice.gateway.as_deref().and_then(Gateway::find),
        invoice.gateway_reference.as_deref(),
    ) else {
        return Ok(Err(Error::Invoice));
    };
    if !gateway.configured().await? {
        return Ok(Err(Error::Gateway(payment_gateways::Error::NotConfigured)));
    }
    db::table("invoices")
        .filter(col("id").eq(invoice.id))
        .update(values! { gateway_checked_at: now() })
        .await?;
    let mut record = Record::new(gateway.name(), SYNC);
    record.invoice_id = Some(invoice.id);
    record.reference = Some(reference.to_string());
    let (update, raw) = match gateway.transaction(reference).await? {
        Ok(found) => found,
        Err(error) => {
            record.message = Some(format!("{error:?}"));
            record.save().await;
            return Ok(Err(Error::Gateway(error)));
        }
    };
    record.payload = Some(clip(&raw, PAYLOAD_MAX));
    let settled = settle(gateway.name(), &update, &mut record).await;
    if let Err(error) = &settled {
        record.outcome = outcome::FAILED;
        record.message = Some(error.to_string());
    }
    let answer = record.outcome;
    record.save().await;
    // An unknown invoice or a wrong amount is the answer, already recorded.
    let _ = settled?;
    Ok(Ok(answer))
}

/// Applies what the gateway reported about a payment to its invoice, noting
/// the outcome on the record.
async fn settle(
    gateway_name: &str,
    update: &PaymentUpdate,
    record: &mut Record,
) -> laravel::Result<Result<(), CallbackError>> {
    record.describe(update);
    let invoice = invoice_for_update(gateway_name, update).await.unwrap_or_else(|error| {
        tracing::error!(%error, gateway = gateway_name, "callback: invoice lookup");
        None
    });
    let Some(invoice) = invoice else {
        record.outcome = outcome::UNKNOWN;
        return Ok(Err(CallbackError::Unknown));
    };
    record.invoice_id = Some(invoice.id);
    match update.status.as_str() {
        payment_gateways::PAID => {
            if update.total_amount < update.fee_customer || update.total_amount - update.fee_customer != invoice.amount
            {
                tracing::error!(
                    gateway = gateway_name, reference = %update.reference, paid = update.total_amount,
                    fee = update.fee_customer, invoice = %invoice.number, amount = invoice.amount,
                    "payment amount does not match the invoice"
                );
                record.outcome = outcome::AMOUNT;
                // The gateway's word is kept, so the reconcile run stops
                // asking about (and re-alerting on) this payment.
                db::table("invoices")
                    .filter(
                        col("id").eq(invoice.id)
                            & col("status").ne(PAID)
                            & col("gateway_reference").eq(&update.reference),
                    )
                    .update(values! { gateway_status: &update.status, updated_at: now() })
                    .await?;
                return Ok(Err(CallbackError::Amount));
            }
            let settlement = Settlement {
                gateway: gateway_name,
                reference: &update.reference,
                fee: update.fee_customer,
                total: update.total_amount,
                paid_at: update.paid_at,
            };
            record.outcome = mark_paid(&invoice, settlement).await?;
        }
        payment_gateways::EXPIRED | payment_gateways::FAILED | payment_gateways::REFUND
            if invoice.gateway_reference.as_deref() == Some(update.reference.as_str()) =>
        {
            // A paid invoice keeps its PAID unless the gateway refunds it:
            // an expiry or failure arriving late must not mask the payment.
            // The reference is checked again in the update: a new checkout
            // may have replaced the payment since the invoice was loaded.
            let mut rows = col("id").eq(invoice.id) & col("gateway_reference").eq(&update.reference);
            if update.status != payment_gateways::REFUND {
                rows &= col("status").ne(PAID);
            }
            db::table("invoices")
                .filter(rows)
                .update(values! { gateway_status: &update.status, updated_at: now() })
                .await?;
            record.outcome = if update.status == payment_gateways::REFUND {
                tracing::warn!(gateway = gateway_name, reference = %update.reference, invoice = %invoice.number, "refund: adjust the subscription by hand");
                outcome::REFUNDED
            } else {
                outcome::CLOSED
            };
        }
        payment_gateways::PENDING => record.outcome = outcome::PENDING,
        _ => record.outcome = outcome::IGNORED,
    }
    Ok(Ok(()))
}

async fn invoice_for_update(gateway: &str, event: &PaymentUpdate) -> laravel::Result<Option<Invoice>> {
    if let Some((number, _)) = event.merchant_ref.rsplit_once('-')
        && !number.is_empty()
        && let Some(row) = Invoice::first_where(Invoice::number.eq(number)).await?
    {
        return Ok(Some(row));
    }
    Invoice::first_where(Invoice::gateway.eq(gateway) & Invoice::gateway_reference.eq(&event.reference)).await
}

/// A payment that settles an invoice.
struct Settlement<'a> {
    gateway: &'a str,
    reference: &'a str,
    fee: u64,
    total: u64,
    /// Unix seconds, 0 = now.
    paid_at: i64,
}

/// Marks the invoice paid and starts its plan. Answers an `outcome`.
async fn mark_paid(invoice: &Invoice, payment: Settlement<'_>) -> laravel::Result<&'static str> {
    let paid_at = if payment.paid_at > 0 {
        Timestamp::from_second(payment.paid_at)?
    } else {
        now()
    };
    let grace = setting_days("grace_days").await?;
    let (id, team_id, gateway, reference, fee, total) = (
        invoice.id,
        invoice.team_id,
        payment.gateway,
        payment.reference,
        payment.fee,
        payment.total,
    );
    let paid = db::transaction(async |_| {
        // Billing before the invoice row, the order checkout takes them in.
        locked_subscription(team_id).await?;
        let Some(before) = Invoice::query()
            .filter(Invoice::id.eq(id))
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok::<_, laravel::Error>(Err(None));
        };
        let updated = db::table("invoices")
            .filter(col("id").eq(id) & col("status").ne(PAID))
            .update(values! {
                status: PAID, paid_at: paid_at, gateway: gateway, gateway_status: payment_gateways::PAID,
                gateway_reference: reference, fee_customer: fee, total_amount: total, updated_at: now(),
            })
            .await?;
        if updated == 0 {
            return Ok(Err(Some(before.gateway_reference.unwrap_or_default())));
        }
        let Some(invoice) = Invoice::find(id).await? else {
            return Ok(Err(None));
        };
        // A closed invoice paid late must not undo a plan bought after it.
        let superseded = matches!(before.status.as_str(), CANCELED | EXPIRED)
            && Invoice::query()
                .filter(Invoice::team_id.eq(team_id) & Invoice::status.eq(PAID) & Invoice::id.gt(id))
                .exists()
                .await?;
        if !superseded {
            apply(&invoice, grace).await?;
            cancel_open_invoices(team_id, id).await?;
        }
        // In the transaction: the mail is queued with the payment, or the
        // gateway's retry of the callback sends it.
        notify_paid(&invoice).await?;
        Ok(Ok((invoice, !superseded)))
    })
    .await?;
    // The paying reference is read under the lock: the row loaded before it
    // may predate a concurrent delivery of this same callback.
    Ok(match paid {
        Ok((_, true)) => outcome::PAID,
        Ok((paid, false)) => {
            tracing::warn!(
                gateway, reference, invoice = %paid.number,
                "a closed invoice was paid after a newer one; refund it"
            );
            outcome::SUPERSEDED
        }
        Err(Some(paid_by)) if paid_by != reference => {
            tracing::error!(
                gateway, reference, invoice = %invoice.number,
                "invoice was already paid by another payment; refund the duplicate"
            );
            outcome::DUPLICATE
        }
        Err(Some(_)) => outcome::REPEATED,
        Err(None) => outcome::UNKNOWN,
    })
}

/// The `gateway` of an invoice an admin marked paid by hand.
pub const MANUAL: &str = "manual";

/// An admin records a payment made outside the gateway (an unpaid or expired
/// invoice). Answers an `outcome`: `paid`, or `superseded` when a newer
/// invoice already set the plan.
pub async fn mark_paid_by_hand(invoice: &Invoice, reason: &str) -> laravel::Result<Result<&'static str, Error>> {
    if !matches!(invoice.status.as_str(), UNPAID | EXPIRED) {
        return Ok(Err(Error::Invoice));
    }
    // Unique per invoice: (gateway, gateway_reference) is a unique key.
    let reference = format!("{MANUAL}:{}", invoice.number);
    let settlement = Settlement {
        gateway: MANUAL,
        reference: &reference,
        fee: 0,
        total: invoice.amount,
        paid_at: 0,
    };
    let answer = mark_paid(invoice, settlement).await?;
    let mut record = Record::new(MANUAL, ADMIN);
    record.invoice_id = Some(invoice.id);
    record.status = Some(payment_gateways::PAID.into());
    record.total_amount = invoice.amount;
    record.outcome = answer;
    record.message = Some(reason.to_string());
    record.save().await;
    Ok(match answer {
        outcome::PAID | outcome::SUPERSEDED => Ok(answer),
        _ => Err(Error::Invoice),
    })
}

/// An admin cancels an unpaid invoice. A payment it opened stays open at the
/// gateway; paying it still settles the invoice.
pub async fn void_invoice(invoice: &Invoice) -> laravel::Result<Result<(), Error>> {
    let canceled = db::table("invoices")
        .filter(col("id").eq(invoice.id) & col("status").eq(UNPAID))
        .update(values! { status: CANCELED, updated_at: now() })
        .await?;
    Ok(if canceled == 0 { Err(Error::Invoice) } else { Ok(()) })
}

/// Extends (same plan, still paid) or starts the paid period.
async fn apply(invoice: &Invoice, grace: i64) -> laravel::Result<()> {
    let sub = locked_subscription(invoice.team_id).await?;
    let current = state(sub.as_ref(), grace);
    let continuing = matches!(current, ACTIVE | GRACE)
        && sub
            .as_ref()
            .is_some_and(|sub| invoice.kind == RENEWAL || sub.plan_id == invoice.plan_id);
    let mut start = now();
    let mut starts_at = Some(start);
    if continuing && let Some(sub) = &sub {
        if let Some(ends) = sub.ends_at {
            start = ends;
        }
        starts_at = sub.starts_at;
    }
    let anchor = starts_at.unwrap_or(start).in_tz("UTC")?.day();
    let ends_at = period_end(start, &invoice.period, anchor)?;
    let period = Period {
        plan_id: invoice.plan_id,
        period: invoice.period.clone(),
        starts_at: if continuing { starts_at } else { Some(start) },
        ends_at: Some(ends_at),
        trial_used_at: None,
    };
    write_period(invoice.team_id, sub.as_ref(), period).await
}

/// An admin gives a team a plan for some days (extends the same plan).
pub async fn grant(team: &Team, plan_id: u64, days_granted: i64) -> laravel::Result<Result<(), Error>> {
    let plan = match Plan::find(plan_id).await? {
        Some(plan) if !plan.is_default && (1..=3660).contains(&days_granted) => plan,
        _ => return Ok(Err(Error::Plan)),
    };
    let grace = setting_days("grace_days").await?;
    let team_id = team.id;
    db::transaction(async |_| {
        let sub = locked_subscription(team_id).await?;
        let mut start = now();
        let mut starts_at = Some(start);
        if let Some(sub) = &sub
            && state(Some(sub), grace) != FREE
            && sub.plan_id == plan.id
            && let Some(ends) = sub.ends_at.filter(|ends| *ends > start)
        {
            start = ends;
            starts_at = sub.starts_at;
        }
        let period = match sub.as_ref().map(|sub| sub.period.as_str()) {
            None | Some("") | Some(TRIAL) => MONTHLY.to_string(),
            Some(period) => period.to_string(),
        };
        let period = Period {
            plan_id: plan.id,
            period,
            starts_at,
            ends_at: Some(start + days(days_granted)),
            trial_used_at: None,
        };
        write_period(team_id, sub.as_ref(), period).await
    })
    .await?;
    Ok(Ok(()))
}

/// An admin ends a team's plan now.
pub async fn end(team: &Team) -> laravel::Result<Result<(), Error>> {
    let grace = setting_days("grace_days").await?;
    let team_id = team.id;
    let ended = db::transaction(async |_| {
        let Some(sub) = locked_subscription(team_id)
            .await?
            .filter(|sub| state(Some(sub), grace) != FREE)
        else {
            return Ok::<_, laravel::Error>(false);
        };
        db::table("subscriptions")
            .filter(col("id").eq(sub.id))
            .update(values! { canceled_at: now(), ended_notified_at: now(), updated_at: now() })
            .await?;
        Ok(true)
    })
    .await?;
    if !ended {
        return Ok(Err(Error::NotSubscribed));
    }
    cancel_open_invoices(team.id, 0).await?;
    Ok(Ok(()))
}

async fn open_invoice(team_id: u64, kind: Option<&str>) -> laravel::Result<Option<Invoice>> {
    Invoice::query()
        .filter(Invoice::team_id.eq(team_id) & Invoice::status.eq(UNPAID))
        .filter(kind.map(|kind| Invoice::kind.eq(kind)))
        .order_by(Invoice::id.desc())
        .first()
        .await
}

async fn cancel_open_invoices(team_id: u64, keep: u64) -> laravel::Result<()> {
    db::table("invoices")
        .filter(col("team_id").eq(team_id) & col("status").eq(UNPAID) & col("id").ne(keep))
        .update(values! { status: CANCELED, updated_at: now() })
        .await?;
    Ok(())
}

async fn issue(
    team_id: u64,
    plan: &Plan,
    period: &str,
    kind: &str,
    due: Timestamp,
    by: Option<u64>,
) -> laravel::Result<Invoice> {
    let mut attempts = 0;
    loop {
        let mut random = [0u8; 3];
        rand::thread_rng().fill_bytes(&mut random);
        // No separators: a double-click selects the whole number.
        let number = format!(
            "INV{}{}",
            laravel::now().in_tz("UTC")?.strftime("%Y%m%d"),
            hex::encode(random).to_uppercase()
        );
        // In a savepoint: a number drawn twice fails alone, and the caller's
        // transaction carries on with the next draw.
        let created = db::transaction(async |_| {
            create!(Invoice {
                number: number,
                team_id: team_id,
                plan_id: plan.id,
                plan_name: &plan.name,
                period: period,
                kind: kind,
                status: UNPAID,
                amount: plans::price(plan, period),
                due_at: Some(due),
                created_by: by
            })
            .await
        })
        .await;
        attempts += 1;
        match created {
            Err(error) if attempts < 5 && db::is_unique_violation(&error) => continue,
            created => return created,
        }
    }
}

async fn date_for(user: &User, at: Option<Timestamp>) -> laravel::Result<String> {
    let zone = Settings::load().await?.member_zone(&user.timezone);
    Ok(at
        .and_then(|at| at.in_tz(&zone).ok())
        .map(|at| at.strftime("%d-%m-%Y").to_string())
        .unwrap_or_default())
}

async fn notify_paid(invoice: &Invoice) -> laravel::Result<()> {
    let Some(team) = Team::find(invoice.team_id).await? else {
        return Ok(());
    };
    let (Some(owner), Some(sub)) = (User::find(team.owner_id).await?, subscription_of(team.id).await?) else {
        return Ok(());
    };
    let until = date_for(&owner, sub.ends_at).await?;
    let path = invoice_path(team.id, invoice);
    let replace = [
        ("plan", invoice.plan_name.clone()),
        ("team", team.name.clone()),
        ("date", until.clone()),
    ];
    notify(&owner, "billing.paid", &replace, Some(json!({ "url": path }))).await;
    let data = [
        ("team", team.name.clone()),
        ("plan", invoice.plan_name.clone()),
        ("number", invoice.number.clone()),
        ("amount", plans::idr(invoice.total_amount)),
        ("date", until),
        ("link", absolute(&path)),
    ];
    if let Err(error) = mail::send("billing.paid", &owner.locale, &owner.email, &data).await {
        tracing::error!(%error, "mail billing.paid");
    }
    Ok(())
}

// --------------------------------------------------------------- heartbeat

#[derive(Debug, Default, PartialEq, Eq)]
pub struct RunResult {
    /// Open payments asked about at the gateway.
    pub checked: u64,
    pub renewals: u64,
    pub reminders: u64,
    pub expired: u64,
    pub ended: u64,
}

/// Checks open payments at the gateway, issues renewal invoices, sends
/// reminders, expires unpaid invoices and announces lapsed plans
/// (`billing:run`, every five minutes). A failing step or row is logged and
/// the rest still runs.
pub async fn run() -> laravel::Result<RunResult> {
    let mut result = RunResult::default();
    // Before the billing switch, as callbacks are: a payment made before it
    // was switched off still counts.
    result.checked = reconcile().await;
    let settings = Settings::load().await?;
    if !settings.feature("billing") {
        return Ok(result);
    }
    let grace = settings.int("billing.grace_days");
    let renewal_days = settings.int("billing.renewal_days");
    let now = now();

    let due = async {
        let open: Vec<u64> = Invoice::query()
            .filter(Invoice::status.eq(UNPAID))
            .get()
            .await?
            .into_iter()
            .map(|invoice| invoice.team_id)
            .collect();
        Subscription::query()
            .filter(Subscription::period.is_in([MONTHLY, YEARLY]))
            .filter(Subscription::canceled_at.is_null() & Subscription::cancel_at_period_end.eq(false))
            .filter(Subscription::ends_at.le(now + days(renewal_days)) & Subscription::ends_at.gt(now - days(grace)))
            .filter(Subscription::team_id.is_not_in(&open))
            .get()
            .await
    };
    for sub in logged("due renewals", due.await) {
        match issue_renewal(&sub, grace).await {
            Ok(true) => result.renewals += 1,
            Ok(false) => {}
            Err(error) => tracing::error!(%error, team = sub.team_id, "billing run: renewal"),
        }
    }

    let ending = Subscription::query()
        .filter(Subscription::canceled_at.is_null() & Subscription::cancel_at_period_end.eq(false))
        .filter(Subscription::ends_at.gt(now) & Subscription::ends_at.le(now + days(7)))
        .get()
        .await;
    for sub in logged("reminders", ending) {
        let team = sub.team_id;
        match remind(sub).await {
            Ok(true) => result.reminders += 1,
            Ok(false) => {}
            Err(error) => tracing::error!(%error, team, "billing run: reminder"),
        }
    }

    let expired = db::table("invoices")
        .filter(col("status").eq(UNPAID) & col("due_at").lt(now))
        .update(values! { status: EXPIRED, updated_at: now })
        .await;
    match expired {
        Ok(expired) => result.expired = expired,
        Err(error) => tracing::error!(%error, "billing run: expire invoices"),
    }

    let lapsed = Subscription::query()
        .filter(Subscription::canceled_at.is_null() & Subscription::ended_notified_at.is_null())
        .filter(Subscription::ends_at.le(now))
        .get()
        .await;
    for sub in logged("lapsed plans", lapsed) {
        if state(Some(&sub), grace) != FREE {
            continue; // still in grace
        }
        let wait = if sub.period == TRIAL || sub.cancel_at_period_end {
            0
        } else {
            grace
        };
        let claimed = db::table("subscriptions")
            .filter(col("id").eq(sub.id) & col("canceled_at").is_null() & col("ended_notified_at").is_null())
            .filter(col("ends_at").le(now - days(wait)))
            .update(values! { ended_notified_at: now })
            .await;
        if !matches!(claimed, Ok(1..)) {
            continue;
        }
        result.ended += 1;
        if let Err(error) = announce_ended(&sub).await {
            tracing::error!(%error, team = sub.team_id, "billing run: ended notice");
        }
    }
    Ok(result)
}

/// How many open payments one run asks about: each is a gateway request.
const RECONCILE_BATCH: u64 = 20;

/// Asks the gateway about open payments whose callback may have been lost:
/// opened a while ago, not asked about lately, from the last week.
async fn reconcile() -> u64 {
    let now = now();
    let open = Invoice::query()
        .filter(Invoice::gateway_reference.is_not_null() & Invoice::gateway_status.eq(payment_gateways::PENDING))
        // Opened in the last week (a renewal may be paid well after it was
        // raised), not just now, and not asked about lately.
        .filter(Invoice::status.ne(PAID))
        .filter(Invoice::updated_at.lt(now - SignedDuration::from_mins(10)) & Invoice::updated_at.gt(now - days(7)))
        .filter(
            Invoice::gateway_checked_at.is_null() | Invoice::gateway_checked_at.lt(now - SignedDuration::from_mins(15)),
        )
        // Least recently asked first, so a long backlog takes turns.
        .order_by(db::expr(db::raw!("COALESCE(gateway_checked_at, created_at)")).asc())
        .order_by(Invoice::id)
        .limit(RECONCILE_BATCH)
        .get()
        .await;
    let mut checked = 0;
    for invoice in logged("open payments", open) {
        match sync_invoice(&invoice).await {
            Ok(Ok(_)) => checked += 1,
            Ok(Err(error)) => tracing::warn!(?error, invoice = %invoice.number, "billing run: payment status"),
            Err(error) => tracing::error!(%error, invoice = %invoice.number, "billing run: payment status"),
        }
    }
    checked
}

fn logged<T>(step: &str, rows: laravel::Result<Vec<T>>) -> Vec<T> {
    rows.unwrap_or_else(|error| {
        tracing::error!(%error, "billing run: {step}");
        Vec::new()
    })
}

async fn announce_ended(sub: &Subscription) -> laravel::Result<()> {
    if let Some(team) = Team::find(sub.team_id).await?
        && let Some(owner) = User::find(team.owner_id).await?
    {
        let plan = Plan::find(sub.plan_id).await?.map(|plan| plan.name).unwrap_or_default();
        let replace = [("plan", plan), ("team", team.name.clone())];
        notify(
            &owner,
            "billing.ended",
            &replace,
            Some(json!({ "url": format!("/teams/{}/billing", team.id) })),
        )
        .await;
    }
    Ok(())
}

async fn issue_renewal(sub: &Subscription, grace: i64) -> laravel::Result<bool> {
    let (team_id, sub_id) = (sub.team_id, sub.id);
    db::transaction(async |_| {
        let Some(locked) = locked_subscription(team_id).await? else {
            return Ok::<_, laravel::Error>(false);
        };
        if locked.id != sub_id || locked.cancel_at_period_end || locked.canceled_at.is_some() {
            return Ok(false);
        }
        if open_invoice(team_id, None).await?.is_some() {
            return Ok(false);
        }
        let plan_id = locked.next_plan_id.unwrap_or(locked.plan_id);
        let period = locked.next_period.clone().unwrap_or_else(|| locked.period.clone());
        let plan = match sellable(plan_id).await? {
            Ok(plan) if plans::price(&plan, &period) > 0 => plan,
            _ => {
                tracing::warn!(team = team_id, plan = plan_id, %period, "renewal skipped: plan is not sold");
                return Ok(false);
            }
        };
        let Some(ends) = locked.ends_at else { return Ok(false) };
        let mut due = ends + days(grace);
        if due < now() {
            due = now() + days(1);
        }
        issue(team_id, &plan, &period, RENEWAL, due, None).await?;
        Ok(true)
    })
    .await
}

/// The 7-, 3- and 1-day reminders before a period ends, each sent once.
/// The stage is claimed in the transaction that queues the mail, so a
/// failure in between leaves it for the next run.
async fn remind(sub: Subscription) -> laravel::Result<bool> {
    db::transaction(async |_| remind_once(sub).await).await
}

async fn remind_once(sub: Subscription) -> laravel::Result<bool> {
    let Some(ends) = sub.ends_at else { return Ok(false) };
    let seconds = (ends - now()).as_secs();
    let left = ((seconds + 86_399) / 86_400).max(1);
    let Some(stage) = [1, 3, 7].into_iter().find(|stage| left <= *stage) else {
        return Ok(false);
    };
    if sub.reminder_stage != 0 && sub.reminder_stage <= stage as i32 {
        return Ok(false);
    }
    let claimed = db::table("subscriptions")
        .filter(col("id").eq(sub.id) & col("ends_at").eq(ends))
        .filter(col("reminder_stage").eq(0) | col("reminder_stage").gt(stage))
        .update(values! { reminder_stage: stage })
        .await?;
    if claimed == 0 {
        return Ok(false);
    }
    let Some(team) = Team::find(sub.team_id).await? else {
        return Ok(false);
    };
    let Some(owner) = User::find(team.owner_id).await? else {
        return Ok(false);
    };
    let plan = Plan::find(sub.plan_id).await?.map(|plan| plan.name).unwrap_or_default();
    let date = date_for(&owner, Some(ends)).await?;
    let billing = format!("/teams/{}/billing", team.id);
    let replace = [
        ("plan", plan.clone()),
        ("team", team.name.clone()),
        ("days", left.to_string()),
        ("date", date.clone()),
    ];
    if sub.period == TRIAL {
        notify(
            &owner,
            "billing.trial_ending",
            &replace,
            Some(json!({ "url": billing })),
        )
        .await;
        return Ok(true);
    }
    let (link, amount) = match open_invoice(team.id, Some(RENEWAL)).await? {
        Some(invoice) => (invoice_path(team.id, &invoice), plans::idr(invoice.amount)),
        None => (billing, String::new()),
    };
    notify(&owner, "billing.reminder", &replace, Some(json!({ "url": link }))).await;
    let data = [
        ("team", team.name.clone()),
        ("plan", plan),
        ("days", left.to_string()),
        ("date", date),
        ("amount", amount),
        ("link", absolute(&link)),
    ];
    if let Err(error) = mail::send("billing.reminder", &owner.locale, &owner.email, &data).await {
        tracing::error!(%error, "mail billing.reminder");
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periods_keep_their_anchor_day() {
        let at = |text: &str| text.parse::<Timestamp>().unwrap();
        assert_eq!(
            period_end(at("2026-01-31T10:00:00Z"), MONTHLY, 31).unwrap(),
            at("2026-02-28T10:00:00Z")
        );
        assert_eq!(
            period_end(at("2026-02-28T10:00:00Z"), MONTHLY, 31).unwrap(),
            at("2026-03-31T10:00:00Z")
        );
        assert_eq!(
            period_end(at("2024-02-29T00:00:00Z"), YEARLY, 29).unwrap(),
            at("2025-02-28T00:00:00Z")
        );
    }
}
