use laravel::model::model;
use laravel::time::Timestamp;

/// Something a team can subscribe to. Prices are IDR; 0 = not sold for that period.
#[model]
pub struct Plan {
    pub id: u64,
    pub code: String,
    pub name: String,
    pub description: Option<String>,
    #[default]
    pub price_monthly: u64,
    #[default]
    pub price_yearly: u64,
    /// JSON text: {"limits":{key:n},"allows":{key:bool}}.
    pub entitlements: Option<String>,
    #[default]
    pub sort_order: i32,
    #[default]
    pub is_active: bool,
    /// The plan of teams without a subscription.
    #[default]
    pub is_default: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A team's current plan and period (one row per team).
#[model]
pub struct Subscription {
    pub id: u64,
    pub team_id: u64,
    pub plan_id: u64,
    /// `monthly`, `yearly` or `trial`.
    pub period: String,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    #[default]
    pub cancel_at_period_end: bool,
    pub next_plan_id: Option<u64>,
    pub next_period: Option<String>,
    pub canceled_at: Option<Timestamp>,
    pub trial_used_at: Option<Timestamp>,
    /// The last "days left" reminder sent.
    #[default]
    pub reminder_stage: i32,
    pub ended_notified_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// One bill of a team, with its current gateway payment.
#[model]
pub struct Invoice {
    pub id: u64,
    pub number: String,
    /// None once the team is deleted; the invoice stays as the record.
    pub team_id: Option<u64>,
    /// The team's name when billed, kept for the record.
    pub team_name: Option<String>,
    pub plan_id: u64,
    pub plan_name: String,
    pub period: String,
    /// `new` or `renewal`.
    pub kind: String,
    /// `unpaid`, `paid`, `expired` or `canceled`.
    pub status: String,
    pub amount: u64,
    pub due_at: Option<Timestamp>,
    pub paid_at: Option<Timestamp>,
    pub created_by: Option<u64>,
    #[default]
    pub attempts: i32,
    pub pending_payment_gateway: Option<String>,
    pub pending_payment_channel: Option<String>,
    pub gateway: Option<String>,
    pub gateway_reference: Option<String>,
    pub gateway_merchant_ref: Option<String>,
    pub gateway_status: Option<String>,
    pub payment_method: Option<String>,
    pub payment_name: Option<String>,
    pub pay_code: Option<String>,
    pub checkout_url: Option<String>,
    pub qr_url: Option<String>,
    #[default]
    pub fee_customer: u64,
    #[default]
    pub total_amount: u64,
    pub instructions: Option<String>,
    pub transaction_expires_at: Option<Timestamp>,
    /// When the heartbeat last asked the gateway about the open payment.
    pub gateway_checked_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// What a gateway said about a payment and what billing made of it.
#[model]
pub struct PaymentEvent {
    pub id: u64,
    pub gateway: String,
    /// `callback`, `sync`, `checkout` or `admin`.
    pub source: String,
    pub invoice_id: Option<u64>,
    pub reference: Option<String>,
    pub merchant_ref: Option<String>,
    /// The gateway's status (`PAID`, `UNPAID`, …).
    pub status: Option<String>,
    #[default]
    pub total_amount: u64,
    /// See `billing::outcome`.
    pub outcome: String,
    pub message: Option<String>,
    pub ip: Option<String>,
    /// The raw body, cut to a size worth keeping.
    pub payload: Option<String>,
    pub created_at: Timestamp,
}

/// A way to pay, routed to one gateway.
#[model]
pub struct PaymentChannel {
    pub id: u64,
    pub code: String,
    pub name: String,
    pub description: Option<String>,
    pub group_name: String,
    pub gateway: String,
    pub gateway_code: String,
    #[default]
    pub fee_flat: u64,
    #[default]
    pub fee_percent: String,
    #[default]
    pub fee_min: u64,
    #[default]
    pub fee_max: u64,
    #[default]
    pub min_amount: u64,
    #[default]
    pub max_amount: u64,
    /// Minutes; 0 = the gateway's default.
    #[default]
    pub expiry_min: i32,
    #[default]
    pub expiry_max: i32,
    /// An https URL or a data: URL.
    pub icon: Option<String>,
    #[default]
    pub sort_order: i32,
    #[default]
    pub is_active: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "billing_mail_outbox")]
pub struct BillingMail {
    pub id: u64,
    pub invoice_id: u64,
    pub recipient: String,
    pub locale: String,
    pub data: serde_json::Value,
    pub available_at: i64,
}

#[model]
pub struct PaymentAttempt {
    pub id: u64,
    pub invoice_id: u64,
    pub merchant_ref: String,
    pub attempt: i32,
    pub gateway: String,
    pub reference: Option<String>,
}
