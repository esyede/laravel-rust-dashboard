//! Team subscriptions: trial, checkout, invoices, gateway payments and the
//! billing heartbeat. Only the team owner manages billing.

use laravel::cache;
use laravel::db::{self, col, values};
use laravel::model::create;
use laravel::time::{SignedDuration, Timestamp, ToSpan};
use rand::RngCore;
use serde_json::json;

use crate::models::{BillingMail, Invoice, PaymentAttempt, PaymentEvent, Plan, Subscription, Team, User};
use crate::services::mail;
use crate::services::notifications::{notify, try_notify};
use crate::services::payment_gateways::{self, Gateway, PaymentRequest, PaymentUpdate};
use crate::services::plans::{self, MONTHLY, TRIAL, YEARLY};
use crate::services::settings::Settings;
use crate::support::sql::write_once;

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
    /// The invoice's team was deleted before the payment landed: refund it.
    pub const ORPHANED: &str = "orphaned";
    pub const IGNORED: &str = "ignored";
    pub const UNKNOWN: &str = "unknown";
    pub const AMOUNT: &str = "amount";
    pub const SIGNATURE: &str = "signature";
    pub const INVALID: &str = "invalid";
    /// The gateway or the server failed.
    pub const FAILED: &str = "failed";
}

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
    persisted: bool,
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
            persisted: false,
        }
    }

    fn describe(&mut self, update: &PaymentUpdate) {
        let optional = |text: &str| Some(text.to_string()).filter(|text| !text.is_empty());
        self.reference = optional(&update.reference).or(self.reference.take());
        self.merchant_ref = optional(&update.merchant_ref);
        self.status = optional(&update.status);
        self.total_amount = update.total_amount;
    }

    async fn persist(&self) -> laravel::Result<()> {
        write_once(create!(PaymentEvent {
            gateway: clip(&self.gateway, 30),
            source: self.source,
            invoice_id: self.invoice_id,
            reference: self.reference.as_ref().map(|text| clip(text, 100)),
            merchant_ref: self.merchant_ref.as_ref().map(|text| clip(text, 60)),
            status: self.status.as_ref().map(|text| clip(text, 20)),
            total_amount: self.total_amount,
            outcome: self.outcome,
            message: self.message.as_ref().map(|text| clip(text, 255)),
            ip: self.ip.as_ref().map(|text| clip(text, 45)),
            created_at: now()
        }))
        .await?;
        Ok(())
    }

    async fn save(self) {
        if !self.persisted
            && let Err(error) = self.persist().await
        {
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
    let grace = setting_days("grace_days").await?;
    // Keep checkout and its nested invoice savepoint off the transaction callback stack.
    let invoice = db::transaction(async |_| Box::pin(checkout_locked(actor, team, &plan, period, grace)).await).await?;
    Ok(Ok(invoice))
}

async fn checkout_locked(
    actor: &User,
    team: &Team,
    plan: &Plan,
    period: &str,
    grace: i64,
) -> laravel::Result<Option<Invoice>> {
    let sub = locked_subscription(team.id).await?;
    let mut kind = NEW;
    let mut due = now() + days(7);
    if let Some(sub) = sub
        .as_ref()
        .filter(|_| matches!(state(sub.as_ref(), grace), ACTIVE | GRACE))
    {
        if sub.plan_id == plan.id {
            kind = RENEWAL;
            if let Some(ends) = sub.ends_at {
                due = ends + days(grace);
                if due < now() {
                    due = now() + days(1);
                }
            }
        } else if let Some(current) = Plan::find(sub.plan_id).await?
            && monthly_equivalent(plan, period) < monthly_equivalent(&current, &sub.period)
        {
            db::table("subscriptions")
                .filter(col("id").eq(sub.id))
                .update(values! {
                    next_plan_id: plan.id, next_period: period, cancel_at_period_end: false, updated_at: now()
                })
                .await?;
            cancel_open_invoices(team.id, 0).await?;
            return Ok(None);
        }
    }
    if let Some(open) = open_invoice(team.id, None).await?
        && open.plan_id == plan.id
        && open.period == period
        && open.kind == kind
    {
        return Ok(Some(open));
    }
    cancel_open_invoices(team.id, 0).await?;
    let invoice = issue(team.id, plan, period, kind, due, Some(actor.id)).await?;
    Ok(Some(invoice))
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
    Ok(find_invoice(key)
        .await?
        .filter(|invoice| invoice.team_id == Some(team.id)))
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
    let canceled = write_once(
        db::table("invoices")
            .filter(col("id").eq(invoice.id) & col("team_id").eq(team.id) & col("status").eq(UNPAID))
            .update(values! { status: CANCELED, updated_at: now() }),
    )
    .await?;
    Ok(if canceled == 0 { Err(Error::Invoice) } else { Ok(()) })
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
    if invoice.status != UNPAID || invoice.team_id != Some(team.id) {
        return Ok(Err(Error::Invoice));
    }
    let pending = invoice.pending_payment_gateway.is_some();
    let payment_channel = invoice.pending_payment_channel.as_deref().unwrap_or(channel_code);
    let channel = plans::find_channel_by_code(payment_channel).await?;
    if !pending
        && !channel
            .as_ref()
            .is_some_and(|channel| channel.is_active && plans::accepts(channel, invoice.amount))
    {
        return Ok(Err(Error::Channel));
    }
    if !pending && transaction_live(invoice) && invoice.payment_method.as_deref() == Some(payment_channel) {
        return Ok(Ok(()));
    }
    if !pending && invoice.attempts >= MAX_PAYMENT_ATTEMPTS {
        return Ok(Err(Error::Attempts));
    }
    let gateway_name = invoice
        .pending_payment_gateway
        .as_deref()
        .or_else(|| channel.as_ref().map(|channel| channel.gateway.as_str()));
    let Some(gateway) = gateway_name.and_then(Gateway::find) else {
        return Ok(Err(Error::Channel));
    };
    let payment_name = channel
        .as_ref()
        .map_or(payment_channel, |channel| channel.name.as_str());
    if !gateway.configured().await? {
        return Ok(Err(Error::Channel));
    }
    let attempt = if pending {
        invoice.attempts
    } else {
        invoice.attempts + 1
    };
    let merchant_ref = format!("{}-{attempt}", invoice.number);
    if !pending {
        let claimed = db::transaction(async |_| {
            let rows = db::table("invoices")
                .filter(
                    col("id").eq(invoice.id)
                        & col("status").eq(UNPAID)
                        & col("attempts").eq(invoice.attempts)
                        & col("pending_payment_gateway").is_null(),
                )
                .update(values! { attempts: attempt, pending_payment_gateway: gateway.name(),
                pending_payment_channel: payment_channel, gateway_checked_at: now() })
                .await?;
            if rows == 0 {
                return Ok::<_, laravel::Error>(false);
            }
            create!(PaymentAttempt {
                invoice_id: invoice.id,
                merchant_ref: &merchant_ref,
                attempt,
                gateway: gateway.name()
            })
            .await?;
            Ok(true)
        })
        .await?;
        if !claimed {
            return Ok(Err(Error::Invoice));
        }
    }
    let claim =
        col("id").eq(invoice.id) & col("attempts").eq(attempt) & col("pending_payment_gateway").eq(gateway.name());
    let mut record = Record::new(gateway.name(), CHECKOUT);
    record.invoice_id = Some(invoice.id);
    record.merchant_ref = Some(merchant_ref.clone());
    record.message = Some(payment_channel.to_string());
    let response = if let Some(channel) = channel.as_ref().filter(|_| !pending) {
        let name = if actor.name.trim().is_empty() {
            &actor.email
        } else {
            &actor.name
        };
        let item_name = format!("{} ({})", invoice.plan_name, invoice.period);
        let callback = absolute(&gateway.callback_path());
        let return_url = absolute(&invoice_path(team.id, invoice));
        gateway
            .create_payment(PaymentRequest {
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
            })
            .await?
            .map(Some)
    } else {
        gateway.payment_by_merchant_ref(&merchant_ref).await?
    };
    let payment = match response {
        Ok(Some(payment)) if !payment.reference.is_empty() => payment,
        Ok(_) => {
            return Ok(Err(Error::Gateway(payment_gateways::Error::Request(
                "gateway payment is still unconfirmed".to_string(),
            ))));
        }
        Err(error) => {
            if !pending
                && matches!(
                    error,
                    payment_gateways::Error::Rejected | payment_gateways::Error::NotConfigured
                )
            {
                db::table("invoices")
                    .filter(claim.clone())
                    .update(
                        values! { pending_payment_gateway: None::<String>, pending_payment_channel: None::<String> },
                    )
                    .await?;
            }
            tracing::error!(?error, invoice = %invoice.number, "create or recover payment");
            record.message = Some(format!("{payment_channel}: {error}"));
            record.save().await;
            return Ok(Err(Error::Gateway(error)));
        }
    };
    record.reference = Some(payment.reference.clone());
    record.total_amount = invoice.amount + payment.fee_customer;
    if payment.status == payment_gateways::PAID {
        // Keep the claim while checking the paid amount and settling the invoice.
        let mut recovered = invoice.clone();
        recovered.gateway = Some(gateway.name().to_string());
        recovered.gateway_reference = Some(payment.reference);
        recovered.gateway_merchant_ref = Some(merchant_ref);
        return Ok(match Box::pin(sync_invoice(&recovered)).await? {
            Ok(outcome::PAID | outcome::REPEATED | outcome::SUPERSEDED) => Ok(()),
            Ok(_) => Err(Error::Invoice),
            Err(error) => Err(error),
        });
    }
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
    let recorded = db::transaction(async |_| {
        let recorded = db::table("invoices")
        .filter(claim & col("status").eq(UNPAID))
        .update(values! {
            gateway: gateway.name(), gateway_reference: &payment.reference, gateway_merchant_ref: &merchant_ref,
            gateway_status: &status, payment_method: payment_channel, payment_name: payment_name,
            pay_code: optional(payment.pay_code), checkout_url: optional(payment.checkout_url),
            qr_url: optional(payment.qr_url), fee_customer: payment.fee_customer,
            total_amount: invoice.amount + payment.fee_customer,
            instructions: serde_json::to_string(&payment.instructions)?,
            transaction_expires_at: expires, updated_at: now(), gateway_checked_at: None::<Timestamp>, pending_payment_gateway: None::<String>, pending_payment_channel: None::<String>,
        })
        .await?;
        if recorded > 0 {
            db::table("payment_attempts").filter(col("merchant_ref").eq(&merchant_ref))
                .update(values! { reference: &payment.reference }).await?;
        }
        Ok::<_, laravel::Error>(recorded)
    }).await?;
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
            record.message = Some(error.to_string());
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
        .filter(col("id").eq(invoice.id) & col("gateway_reference").eq(reference))
        .update(values! { gateway_checked_at: now() })
        .await?;
    let mut record = Record::new(gateway.name(), SYNC);
    record.invoice_id = Some(invoice.id);
    record.reference = Some(reference.to_string());
    let (mut update, _) = match gateway.transaction(reference).await? {
        Ok(found) => found,
        Err(error) => {
            record.message = Some(error.to_string());
            record.save().await;
            return Ok(Err(Error::Gateway(error)));
        }
    };
    if update.reference != reference {
        record.message = Some("gateway returned a different reference".to_string());
        record.save().await;
        return Ok(Err(Error::Gateway(payment_gateways::Error::Request(
            "gateway returned a different reference".to_string(),
        ))));
    }
    if update.merchant_ref.is_empty() {
        update.merchant_ref = invoice.gateway_merchant_ref.clone().unwrap_or_default();
    }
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
    let invoice = invoice_for_update(gateway_name, update).await?;
    let Some(invoice) = invoice else {
        record.outcome = outcome::UNKNOWN;
        return Ok(Err(CallbackError::Unknown));
    };
    record.invoice_id = Some(invoice.id);
    if matches!(
        update.status.as_str(),
        payment_gateways::FAILED | payment_gateways::EXPIRED
    ) && invoice.pending_payment_gateway.as_deref() == Some(gateway_name)
        && update.merchant_ref == format!("{}-{}", invoice.number, invoice.attempts)
    {
        db::table("invoices")
            .filter(
                col("id").eq(invoice.id)
                    & col("attempts").eq(invoice.attempts)
                    & col("pending_payment_gateway").eq(gateway_name),
            )
            .update(values! { pending_payment_gateway: None::<String>, pending_payment_channel: None::<String> })
            .await?;
        record.outcome = outcome::CLOSED;
        return Ok(Ok(()));
    }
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
            Box::pin(mark_paid(&invoice, settlement, record)).await?;
            if record.outcome == outcome::UNKNOWN {
                return Ok(Err(CallbackError::Unknown));
            }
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
    if event.reference.is_empty() {
        return Ok(None);
    }
    if !event.merchant_ref.is_empty()
        && let Some(attempt) = PaymentAttempt::first_where(PaymentAttempt::merchant_ref.eq(&event.merchant_ref)).await?
    {
        if attempt.gateway != gateway
            || attempt
                .reference
                .as_deref()
                .is_some_and(|value| value != event.reference)
        {
            return Ok(None);
        }
        return Invoice::find(attempt.invoice_id).await;
    }
    if let Some(attempt) = PaymentAttempt::first_where(
        PaymentAttempt::gateway.eq(gateway) & PaymentAttempt::reference.eq(&event.reference),
    )
    .await?
    {
        if !event.merchant_ref.is_empty() && event.merchant_ref != attempt.merchant_ref {
            return Ok(None);
        }
        return Invoice::find(attempt.invoice_id).await;
    }
    if let Some(row) =
        Invoice::first_where(Invoice::gateway.eq(gateway) & Invoice::gateway_reference.eq(&event.reference)).await?
    {
        return Ok(Some(row));
    }
    if let Some((number, suffix)) = event.merchant_ref.rsplit_once('-')
        && let Ok(index) = suffix.parse::<i32>()
        && index > 0
        && let Some(row) = Invoice::first_where(Invoice::number.eq(number)).await?
    {
        // Transactions issued before payment_attempts was introduced can still settle.
        let tracked = PaymentAttempt::query()
            .filter(PaymentAttempt::invoice_id.eq(row.id) & PaymentAttempt::attempt.le(index))
            .exists()
            .await?;
        if !tracked && (row.attempts == 0 || index <= row.attempts) {
            return Ok(Some(row));
        }
    }
    Ok(None)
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
async fn mark_paid(invoice: &Invoice, payment: Settlement<'_>, record: &mut Record) -> laravel::Result<()> {
    let paid_at = if payment.paid_at > 0 {
        Timestamp::from_second(payment.paid_at)?
    } else {
        now()
    };
    let Some(team_id) = invoice.team_id else {
        tracing::warn!(gateway = payment.gateway, reference = payment.reference, invoice = %invoice.number, "a deleted team's invoice was paid; refund it");
        record.outcome = outcome::ORPHANED;
        return Ok(());
    };
    let grace = setting_days("grace_days").await?;
    let (id, gateway, reference, fee, total) = (
        invoice.id,
        payment.gateway,
        payment.reference,
        payment.fee,
        payment.total,
    );
    db::transaction(async |_| {
        locked_subscription(team_id).await?;
        let Some(before) = Invoice::query().filter(Invoice::id.eq(id)).lock_for_update().first().await? else {
            record.outcome = outcome::UNKNOWN;
            return record.persist().await;
        };
        if let Some(merchant_ref) = &record.merchant_ref {
            let attempt = PaymentAttempt::query().filter(PaymentAttempt::merchant_ref.eq(merchant_ref)).lock_for_update().first().await?;
            if let Some(attempt) = attempt {
                if attempt.gateway != gateway || attempt.reference.as_deref().is_some_and(|value| value != reference) {
                    record.outcome = outcome::UNKNOWN;
                    return record.persist().await;
                }
                if attempt.reference.is_none() {
                    db::table("payment_attempts").filter(col("id").eq(attempt.id))
                        .update(values! { reference: reference }).await?;
                }
            }
        }
        if before.status == PAID {
            record.outcome = if before.gateway_reference.as_deref() == Some(reference) && before.gateway.as_deref() == Some(gateway) {
                outcome::REPEATED
            } else {
                tracing::error!(gateway, reference, invoice = %before.number, "duplicate payment; refund it");
                outcome::DUPLICATE
            };
            return record.persist().await;
        }
        db::table("invoices")
            .filter(col("id").eq(id))
            .update(values! {
                status: PAID, paid_at: paid_at, gateway: gateway, gateway_status: payment_gateways::PAID,
                gateway_reference: reference, fee_customer: fee, total_amount: total, updated_at: now(),
                pending_payment_gateway: None::<String>, pending_payment_channel: None::<String>,
            })
            .await?;
        let superseded = matches!(before.status.as_str(), CANCELED | EXPIRED)
            && Invoice::query().filter(Invoice::team_id.eq(team_id) & Invoice::status.eq(PAID) & Invoice::id.gt(id))
                .exists().await?;
        if superseded {
            tracing::warn!(gateway, reference, invoice = %before.number, "a closed invoice was paid after a newer one; refund it");
            record.outcome = outcome::SUPERSEDED;
        } else {
            let invoice = Invoice::find_or_fail(id).await?;
            apply(team_id, &invoice, grace).await?;
            cancel_open_invoices(team_id, id).await?;
            Box::pin(record_paid_notice(&invoice)).await?;
            record.outcome = outcome::PAID;
        }
        record.persist().await
    })
    .await?;
    record.persisted = true;
    if record.outcome == outcome::PAID
        && let Err(error) = Box::pin(deliver_billing_mail(Some(id))).await
    {
        tracing::error!(%error, invoice = id, "billing mail will be retried");
    }
    Ok(())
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
    let mut record = Record::new(MANUAL, ADMIN);
    record.invoice_id = Some(invoice.id);
    record.status = Some(payment_gateways::PAID.into());
    record.total_amount = invoice.amount;
    record.message = Some(reason.to_string());
    Box::pin(mark_paid(invoice, settlement, &mut record)).await?;
    Ok(match record.outcome {
        outcome::PAID | outcome::SUPERSEDED => Ok(record.outcome),
        _ => Err(Error::Invoice),
    })
}

/// An admin cancels an unpaid invoice. A payment it opened stays open at the
/// gateway; paying it still settles the invoice.
pub async fn void_invoice(invoice: &Invoice) -> laravel::Result<Result<(), Error>> {
    let canceled = write_once(
        db::table("invoices")
            .filter(col("id").eq(invoice.id) & col("status").eq(UNPAID))
            .update(values! { status: CANCELED, updated_at: now() }),
    )
    .await?;
    Ok(if canceled == 0 { Err(Error::Invoice) } else { Ok(()) })
}

/// Extends (same plan, still paid) or starts the paid period.
async fn apply(team_id: u64, invoice: &Invoice, grace: i64) -> laravel::Result<()> {
    let sub = locked_subscription(team_id).await?;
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
    write_period(team_id, sub.as_ref(), period).await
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
    let team_name = db::table("teams")
        .filter(col("id").eq(team_id))
        .value::<String>("name")
        .await?;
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
                team_id: Some(team_id),
                team_name: &team_name,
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

async fn record_paid_notice(invoice: &Invoice) -> laravel::Result<()> {
    let Some(team_id) = invoice.team_id else {
        return Ok(());
    };
    let Some(team) = Team::find(team_id).await? else {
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
    try_notify(&owner, "billing.paid", &replace, Some(json!({ "url": path }))).await?;
    let data = [
        ("team", team.name.clone()),
        ("plan", invoice.plan_name.clone()),
        ("number", invoice.number.clone()),
        ("amount", plans::idr(invoice.total_amount)),
        ("date", until),
        ("link", absolute(&path)),
    ];
    create!(BillingMail {
        invoice_id: invoice.id,
        recipient: &owner.email,
        locale: &owner.locale,
        data: serde_json::to_value(data)?,
        available_at: now().as_second()
    })
    .await?;
    Ok(())
}

async fn deliver_billing_mail(invoice_id: Option<u64>) -> laravel::Result<()> {
    let available = now().as_second();
    let rows = BillingMail::query()
        .filter(BillingMail::available_at.le(available))
        .filter(invoice_id.map(|id| BillingMail::invoice_id.eq(id)))
        .order_by(BillingMail::id)
        .limit(100)
        .get()
        .await?;
    for row in rows {
        let claimed = db::table("billing_mail_outbox")
            .filter(col("id").eq(row.id) & col("available_at").le(available))
            .update(values! { available_at: available + 300 })
            .await?;
        if claimed == 0 {
            continue;
        }
        let data: Vec<(String, String)> = serde_json::from_value(row.data.clone())?;
        let data: Vec<_> = data.iter().map(|(key, value)| (key.as_str(), value.clone())).collect();
        match mail::send("billing.paid", &row.locale, &row.recipient, &data).await {
            Ok(()) => {
                row.delete().await?;
            }
            Err(error) => tracing::error!(%error, invoice = row.invoice_id, "billing mail will be retried"),
        }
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
    if let Err(error) = Box::pin(deliver_billing_mail(None)).await {
        tracing::error!(%error, "process billing mail outbox");
    }
    // Before the billing switch, as callbacks are: a payment made before it
    // was switched off still counts.
    result.checked = Box::pin(reconcile_pending()).await + reconcile().await;
    let settings = Settings::load().await?;
    if !settings.feature("billing") {
        return Ok(result);
    }
    let grace = settings.int("billing.grace_days");
    let renewal_days = settings.int("billing.renewal_days");
    let now = now();

    let due = Subscription::query()
        .filter(Subscription::period.is_in([MONTHLY, YEARLY]))
        .filter(Subscription::canceled_at.is_null() & Subscription::cancel_at_period_end.eq(false))
        .filter(Subscription::ends_at.le(now + days(renewal_days)) & Subscription::ends_at.gt(now - days(grace)))
        .filter(!db::exists(db::table("invoices").filter(
            col("invoices.team_id").eq(col("subscriptions.team_id")) & Invoice::status.eq(UNPAID),
        )));
    let mut last_id = 0;
    loop {
        let rows = logged(
            "due renewals",
            due.clone()
                .filter(Subscription::id.gt(last_id))
                .order_by(Subscription::id)
                .limit(BILLING_BATCH)
                .get()
                .await,
        );
        let Some(last) = rows.last() else { break };
        last_id = last.id;
        for sub in rows {
            match issue_renewal(&sub, grace, renewal_days).await {
                Ok(true) => result.renewals += 1,
                Ok(false) => {}
                Err(error) => tracing::error!(%error, team = sub.team_id, "billing run: renewal"),
            }
        }
    }

    let ending = Subscription::query()
        .filter(Subscription::canceled_at.is_null() & Subscription::cancel_at_period_end.eq(false))
        .filter(Subscription::ends_at.gt(now) & Subscription::ends_at.le(now + days(7)));
    let mut last_id = 0;
    loop {
        let rows = logged(
            "reminders",
            ending
                .clone()
                .filter(Subscription::id.gt(last_id))
                .order_by(Subscription::id)
                .limit(BILLING_BATCH)
                .get()
                .await,
        );
        let Some(last) = rows.last() else { break };
        last_id = last.id;
        for sub in rows {
            let team = sub.team_id;
            match remind(sub).await {
                Ok(true) => result.reminders += 1,
                Ok(false) => {}
                Err(error) => tracing::error!(%error, team, "billing run: reminder"),
            }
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
        .filter(Subscription::ends_at.le(now));
    let mut last_id = 0;
    loop {
        let rows = logged(
            "lapsed plans",
            lapsed
                .clone()
                .filter(Subscription::id.gt(last_id))
                .order_by(Subscription::id)
                .limit(BILLING_BATCH)
                .get()
                .await,
        );
        let Some(last) = rows.last() else { break };
        last_id = last.id;
        for sub in rows {
            if state(Some(&sub), grace) != FREE {
                continue; // still in grace
            }
            let wait = if sub.period == TRIAL || sub.cancel_at_period_end {
                0
            } else {
                grace
            };
            let claimed = write_once(
                db::table("subscriptions")
                    .filter(col("id").eq(sub.id) & col("canceled_at").is_null() & col("ended_notified_at").is_null())
                    .filter(col("ends_at").le(now - days(wait)))
                    .update(values! { ended_notified_at: now }),
            )
            .await;
            if !matches!(claimed, Ok(1..)) {
                continue;
            }
            result.ended += 1;
            if let Err(error) = announce_ended(&sub).await {
                tracing::error!(%error, team = sub.team_id, "billing run: ended notice");
            }
        }
    }
    Ok(result)
}

/// How many open payments one run asks about: each is a gateway request.
const RECONCILE_BATCH: u64 = 20;
const BILLING_BATCH: u64 = 200;

async fn reconcile_pending() -> u64 {
    let checked_at = now();
    let before = checked_at - SignedDuration::from_mins(15);
    let stale = col("gateway_checked_at").is_null() | col("gateway_checked_at").lt(before);
    let pending = Invoice::query()
        .filter(Invoice::status.eq(UNPAID) & Invoice::pending_payment_gateway.is_not_null())
        .filter(stale.clone())
        .order_by(Invoice::gateway_checked_at)
        .order_by(Invoice::id)
        .limit(5)
        .get()
        .await;
    let mut checked = 0;
    for invoice in logged("unconfirmed payment attempts", pending) {
        let result = async {
            let claimed = db::table("invoices")
                .filter(
                    col("id").eq(invoice.id)
                        & col("attempts").eq(invoice.attempts)
                        & col("status").eq(UNPAID)
                        & col("pending_payment_gateway").is_not_null()
                        & stale.clone(),
                )
                .update(values! { gateway_checked_at: checked_at })
                .await?;
            if claimed == 0 {
                return Ok::<_, laravel::Error>(false);
            }
            let Some(team_id) = invoice.team_id else {
                return Ok(false);
            };
            let team = Team::find_or_fail(team_id).await?;
            let actor = User::find_or_fail(team.owner_id).await?;
            Ok(Box::pin(pay(&actor, &team, &invoice, "")).await?.is_ok())
        }
        .await;
        match result {
            Ok(true) => checked += 1,
            Ok(false) => {}
            Err(error) => tracing::error!(%error, invoice = %invoice.number, "recover payment attempt"),
        }
    }
    checked
}

/// Asks the gateway about open payments whose callback may have been lost:
/// opened a while ago, not asked about lately, from the last week.
async fn reconcile() -> u64 {
    let now = now();
    let open = Invoice::query()
        .filter(Invoice::pending_payment_gateway.is_null())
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
            Ok(Err(Error::Gateway(payment_gateways::Error::NotConfigured))) => {
                let gateway = invoice.gateway.as_deref().unwrap_or_default();
                let key = format!("billing:reconcile:gateway-not-configured:{gateway}");
                if cache::add(&key, true, 1.hours()).await.unwrap_or(true) {
                    tracing::warn!(gateway, invoice = %invoice.number, "billing run: payment gateway not configured");
                }
            }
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

async fn issue_renewal(sub: &Subscription, grace: i64, renewal_days: i64) -> laravel::Result<bool> {
    let (team_id, sub_id) = (sub.team_id, sub.id);
    db::transaction(async |_| {
        let Some(locked) = locked_subscription(team_id).await? else {
            return Ok::<_, laravel::Error>(false);
        };
        let checked_at = now();
        if locked.id != sub_id
            || locked.cancel_at_period_end
            || locked.canceled_at.is_some()
            || !matches!(locked.period.as_str(), MONTHLY | YEARLY)
            || !locked
                .ends_at
                .is_some_and(|ends| ends <= checked_at + days(renewal_days) && ends > checked_at - days(grace))
        {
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
        .filter(col("canceled_at").is_null() & col("cancel_at_period_end").eq(false))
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
