//! Payment gateways. Billing talks to them only through `Gateway`: list
//! channels, open a payment, read a signed callback and ask a payment's
//! status. TriPay is the one gateway today.

use std::time::Duration;

use hmac::{Hmac, Mac};
use laravel::cache;
use laravel::http::client;
use laravel::stream::TryStreamExt;
use laravel::time::ToSpan;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;

use crate::services::settings::{self, Field, Settings};

pub const PAID: &str = "PAID";
pub const PENDING: &str = "UNPAID";
pub const EXPIRED: &str = "EXPIRED";
pub const FAILED: &str = "FAILED";
pub const REFUND: &str = "REFUND";

const CHANNELS_CACHE: &str = "billing.tripay.channels";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("billing.gateway_not_configured")]
    NotConfigured,
    #[error("billing.gateway_failed")]
    Request(String),
    #[error("billing.gateway_failed")]
    Rejected,
    #[error("billing.gateway_signature")]
    Signature,
}

/// A way to pay as the gateway lists it.
#[derive(Debug, Clone)]
pub struct GatewayChannel {
    pub code: String,
    pub name: String,
    pub group: String,
    pub icon: String,
    pub fee_flat: u64,
    pub fee_percent: String,
    pub min_amount: u64,
    pub max_amount: u64,
}

pub struct PaymentRequest<'a> {
    pub channel: &'a str,
    /// Ours: "<invoice number>-<attempt>".
    pub merchant_ref: &'a str,
    pub amount: u64,
    pub customer_name: &'a str,
    pub customer_email: &'a str,
    pub item_sku: &'a str,
    pub item_name: &'a str,
    pub callback_url: &'a str,
    pub return_url: &'a str,
    /// Minutes the payment stays open (0 = the gateway's default).
    pub expires_in: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Instruction {
    pub title: String,
    #[serde(default)]
    pub steps: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Payment {
    pub reference: String,
    pub fee_customer: u64,
    pub pay_code: String,
    pub checkout_url: String,
    pub qr_url: String,
    pub status: String,
    /// Unix seconds, 0 = unknown.
    pub expires_at: i64,
    pub instructions: Vec<Instruction>,
}

/// A payment status change the gateway reported.
#[derive(Debug, Default)]
pub struct PaymentUpdate {
    pub reference: String,
    pub merchant_ref: String,
    pub status: String,
    /// What the customer paid, the gateway's fee included.
    pub total_amount: u64,
    pub fee_customer: u64,
    /// Unix seconds, 0 = now.
    pub paid_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gateway {
    Tripay,
}

impl Gateway {
    pub const ALL: [Gateway; 1] = [Gateway::Tripay];

    pub fn find(name: &str) -> Option<Gateway> {
        Self::ALL.into_iter().find(|gateway| gateway.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Gateway::Tripay => "tripay",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Gateway::Tripay => "TriPay",
        }
    }

    /// The panel settings the gateway needs.
    pub fn settings(self) -> &'static [Field] {
        match self {
            Gateway::Tripay => settings::TRIPAY,
        }
    }

    pub async fn configured(self) -> laravel::Result<bool> {
        Ok(Tripay::load().await?.configured())
    }

    pub async fn mode(self) -> laravel::Result<&'static str> {
        Ok(Tripay::load().await?.mode())
    }

    pub async fn channels(self) -> laravel::Result<Result<Vec<GatewayChannel>, Error>> {
        Tripay::load().await?.channels().await
    }

    pub async fn create_payment(self, request: PaymentRequest<'_>) -> laravel::Result<Result<Payment, Error>> {
        Tripay::load().await?.create_payment(request).await
    }

    pub async fn payment_by_merchant_ref(self, merchant_ref: &str) -> laravel::Result<Result<Option<Payment>, Error>> {
        Tripay::load().await?.payment_by_merchant_ref(merchant_ref).await
    }

    /// `Ok(None)`: a verified callback about something else (acknowledge it).
    pub async fn parse_callback(
        self,
        body: &[u8],
        header: impl Fn(&str) -> Option<String>,
    ) -> laravel::Result<Result<Option<PaymentUpdate>, Error>> {
        Ok(Tripay::load().await?.parse_callback(body, header))
    }

    /// Asks the gateway where a payment stands, with its raw answer.
    pub async fn transaction(self, reference: &str) -> laravel::Result<Result<(PaymentUpdate, String), Error>> {
        Tripay::load().await?.transaction(reference).await
    }

    /// Checks the credentials with a harmless call.
    pub async fn test(self) -> laravel::Result<Result<(), Error>> {
        Ok(Tripay::load().await?.fetch_channels().await?.map(|_| ()))
    }

    pub fn callback_path(self) -> String {
        format!("/api/webhooks/{}", self.name())
    }
}

/// The gateways with credentials.
pub async fn configured() -> laravel::Result<Vec<Gateway>> {
    let mut out = Vec::new();
    for gateway in Gateway::ALL {
        if gateway.configured().await? {
            out.push(gateway);
        }
    }
    Ok(out)
}

// ----------------------------------------------------------------- tripay

struct Tripay {
    mode: String,
    merchant_code: String,
    api_key: String,
    private_key: String,
    base_url: String,
}

#[derive(Serialize, Deserialize)]
struct TripayChannel {
    #[serde(default)]
    group: String,
    code: String,
    name: String,
    #[serde(default)]
    icon_url: String,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    minimum_amount: Option<i64>,
    #[serde(default)]
    maximum_amount: Option<i64>,
    #[serde(default)]
    fee_customer: TripayFee,
}

#[derive(Serialize, Deserialize, Default)]
struct TripayFee {
    #[serde(default)]
    flat: Option<i64>,
    #[serde(default)]
    percent: Option<Value>,
}

#[derive(Deserialize)]
struct TripayTransaction {
    reference: String,
    #[serde(default)]
    fee_customer: u64,
    #[serde(default)]
    pay_code: Option<String>,
    #[serde(default)]
    checkout_url: Option<String>,
    #[serde(default)]
    qr_url: Option<String>,
    #[serde(default)]
    status: String,
    #[serde(default)]
    expired_time: i64,
    #[serde(default)]
    instructions: Vec<Instruction>,
}

#[derive(Deserialize)]
struct TripayDetail {
    #[serde(default)]
    reference: String,
    merchant_ref: Option<String>,
    #[serde(default)]
    amount: u64,
    #[serde(default)]
    fee_customer: u64,
    #[serde(default)]
    status: String,
    paid_at: Option<i64>,
    #[serde(default)]
    order_items: Vec<TripayItem>,
}

#[derive(Deserialize)]
struct TripayItem {
    #[serde(default)]
    subtotal: u64,
}

impl TripayDetail {
    /// What the customer paid. The docs leave open whether `amount` holds
    /// the customer's fee; the order items (the invoice amount alone) tell.
    fn total_amount(&self) -> u64 {
        let items: u64 = self.order_items.iter().map(|item| item.subtotal).sum();
        if self.fee_customer > 0 && (items == 0 || self.amount == items) {
            self.amount + self.fee_customer
        } else {
            self.amount
        }
    }
}

#[derive(Deserialize)]
struct TripayCallback {
    #[serde(default)]
    reference: String,
    merchant_ref: Option<String>,
    #[serde(default)]
    total_amount: u64,
    #[serde(default)]
    fee_customer: u64,
    #[serde(default)]
    status: String,
    paid_at: Option<i64>,
}

impl Tripay {
    async fn load() -> laravel::Result<Self> {
        let settings = Settings::load().await?;
        Ok(Self {
            mode: settings.string("tripay.mode"),
            merchant_code: settings.string("tripay.merchant_code"),
            api_key: settings.string("tripay.api_key"),
            private_key: settings.string("tripay.private_key"),
            base_url: laravel::config()
                .section::<crate::config::site::Site>()
                .tripay_base_url
                .clone(),
        })
    }

    fn mode(&self) -> &'static str {
        if self.mode == "production" {
            "production"
        } else {
            "sandbox"
        }
    }

    fn configured(&self) -> bool {
        !self.merchant_code.is_empty() && !self.api_key.is_empty() && !self.private_key.is_empty()
    }

    fn base_url(&self) -> String {
        if !self.base_url.is_empty() {
            return self.base_url.trim_end_matches('/').to_string();
        }
        match self.mode() {
            "production" => "https://tripay.co.id/api".into(),
            _ => "https://tripay.co.id/api-sandbox".into(),
        }
    }

    fn sign(&self, data: &[u8]) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.private_key.as_bytes()).expect("hmac accepts any key");
        mac.update(data);
        hex::encode(mac.finalize().into_bytes())
    }

    async fn fetch_channels(&self) -> laravel::Result<Result<Vec<TripayChannel>, Error>> {
        if !self.configured() {
            return Ok(Err(Error::NotConfigured));
        }
        match self
            .call(client::get(format!("{}/merchant/payment-channel", self.base_url())))
            .await?
        {
            Ok(data) => Ok(serde_json::from_value(data).map_err(|error| Error::Request(error.to_string()))),
            Err(error) => Ok(Err(error)),
        }
    }

    async fn channels(&self) -> laravel::Result<Result<Vec<GatewayChannel>, Error>> {
        if !self.configured() {
            return Ok(Err(Error::NotConfigured));
        }
        let channels = match cache::get::<Vec<TripayChannel>>(CHANNELS_CACHE).await {
            Ok(Some(channels)) => channels,
            _ => match self.fetch_channels().await? {
                Ok(channels) => {
                    if let Err(error) = cache::put(CHANNELS_CACHE, &channels, 10.minutes()).await {
                        tracing::warn!(%error, "tripay channels: caching failed");
                    }
                    channels
                }
                Err(error) => return Ok(Err(error)),
            },
        };
        Ok(Ok(channels
            .into_iter()
            .filter(|channel| channel.active)
            .map(|channel| GatewayChannel {
                code: channel.code,
                name: channel.name,
                group: channel.group,
                icon: channel.icon_url,
                fee_flat: channel.fee_customer.flat.unwrap_or(0).max(0) as u64,
                fee_percent: match channel.fee_customer.percent {
                    Some(Value::String(text)) => text,
                    Some(Value::Number(number)) => number.to_string(),
                    _ => "0".into(),
                },
                min_amount: channel.minimum_amount.unwrap_or(0).max(0) as u64,
                max_amount: channel.maximum_amount.unwrap_or(0).max(0) as u64,
            })
            .collect()))
    }

    async fn create_payment(&self, request: PaymentRequest<'_>) -> laravel::Result<Result<Payment, Error>> {
        if !self.configured() {
            return Ok(Err(Error::NotConfigured));
        }
        let amount = request.amount.to_string();
        let signature = self.sign(format!("{}{}{amount}", self.merchant_code, request.merchant_ref).as_bytes());
        let mut form: Vec<(&str, String)> = vec![
            ("method", request.channel.into()),
            ("merchant_ref", request.merchant_ref.into()),
            ("amount", amount.clone()),
            ("customer_name", request.customer_name.into()),
            ("customer_email", request.customer_email.into()),
            ("callback_url", request.callback_url.into()),
            ("return_url", request.return_url.into()),
            ("signature", signature),
            ("order_items[0][sku]", request.item_sku.into()),
            ("order_items[0][name]", request.item_name.into()),
            ("order_items[0][price]", amount),
            ("order_items[0][quantity]", "1".into()),
        ];
        if request.expires_in > 0 {
            let at = laravel::now().timestamp().as_second() + request.expires_in * 60;
            form.push(("expired_time", at.to_string()));
        }
        let data = match self
            .call(client::post(format!("{}/transaction/create", self.base_url())).form(form))
            .await?
        {
            Ok(data) => data,
            Err(error) => return Ok(Err(error)),
        };
        let transaction: TripayTransaction = match serde_json::from_value(data) {
            Ok(transaction) => transaction,
            Err(error) => return Ok(Err(Error::Request(error.to_string()))),
        };
        Ok(Ok(Payment {
            reference: transaction.reference,
            fee_customer: transaction.fee_customer,
            pay_code: transaction.pay_code.unwrap_or_default(),
            checkout_url: transaction.checkout_url.unwrap_or_default(),
            qr_url: transaction.qr_url.unwrap_or_default(),
            status: transaction.status.to_uppercase(),
            expires_at: transaction.expired_time,
            instructions: transaction.instructions,
        }))
    }

    async fn payment_by_merchant_ref(&self, merchant_ref: &str) -> laravel::Result<Result<Option<Payment>, Error>> {
        let request =
            client::get(format!("{}/merchant/transactions", self.base_url())).query([("merchant_ref", merchant_ref)]);
        let data = match self.call(request).await? {
            Ok(data) => data,
            Err(error) => return Ok(Err(error)),
        };
        let Some(rows) = data.as_array() else {
            return Ok(Err(Error::Request(
                "invalid merchant transactions response".to_string(),
            )));
        };
        let mut matching = rows
            .iter()
            .filter(|row| row["merchant_ref"].as_str() == Some(merchant_ref));
        let Some(row) = matching.next() else {
            return Ok(Ok(None));
        };
        if matching.next().is_some() {
            return Ok(Err(Error::Request(
                "multiple gateway transactions for one merchant reference".to_string(),
            )));
        }
        let text = |key: &str| match &row[key] {
            Value::String(value) => value.clone(),
            Value::Number(value) => value.to_string(),
            _ => String::new(),
        };
        let reference = text("reference");
        let status = text("status").to_uppercase();
        let Some(fee_customer) = row["fee_customer"].as_u64() else {
            return Ok(Err(Error::Request("missing gateway transaction fee".to_string())));
        };
        if reference.is_empty() || status.is_empty() {
            return Ok(Err(Error::Request("incomplete gateway transaction".to_string())));
        }
        Ok(Ok(Some(Payment {
            reference,
            status,
            fee_customer,
            pay_code: text("pay_code"),
            checkout_url: text("checkout_url"),
            qr_url: text("qr_url"),
            expires_at: row["expired_at"].as_i64().unwrap_or_default(),
            instructions: vec![],
        })))
    }

    async fn transaction(&self, reference: &str) -> laravel::Result<Result<(PaymentUpdate, String), Error>> {
        if !self.configured() {
            return Ok(Err(Error::NotConfigured));
        }
        let request = client::get(format!("{}/transaction/detail", self.base_url())).query([("reference", reference)]);
        let data = match self.call(request).await? {
            Ok(data) => data,
            Err(error) => return Ok(Err(error)),
        };
        let raw = data.to_string();
        let detail: TripayDetail = match serde_json::from_value(data) {
            Ok(detail) => detail,
            Err(error) => return Ok(Err(Error::Request(error.to_string()))),
        };
        let total_amount = detail.total_amount();
        let update = PaymentUpdate {
            reference: detail.reference,
            merchant_ref: detail.merchant_ref.unwrap_or_default(),
            status: detail.status.to_uppercase(),
            total_amount,
            fee_customer: detail.fee_customer,
            paid_at: detail.paid_at.unwrap_or(0),
        };
        Ok(Ok((update, raw)))
    }

    fn parse_callback(
        &self,
        body: &[u8],
        header: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<PaymentUpdate>, Error> {
        let signature = header("X-Callback-Signature").unwrap_or_default();
        let signature = signature.trim().to_ascii_lowercase();
        if self.private_key.is_empty()
            || signature.is_empty()
            || !constant_time_eq(self.sign(body).as_bytes(), signature.as_bytes())
        {
            return Err(Error::Signature);
        }
        if header("X-Callback-Event").as_deref() != Some("payment_status") {
            return Ok(None);
        }
        let callback: TripayCallback =
            serde_json::from_slice(body).map_err(|error| Error::Request(format!("decode tripay callback: {error}")))?;
        Ok(Some(PaymentUpdate {
            reference: callback.reference,
            merchant_ref: callback.merchant_ref.unwrap_or_default(),
            status: callback.status.to_uppercase(),
            total_amount: callback.total_amount,
            fee_customer: callback.fee_customer,
            paid_at: callback.paid_at.unwrap_or(0),
        }))
    }

    /// Sends the request and unwraps TriPay's `{success, message, data}`.
    async fn call(&self, request: client::PendingRequest) -> laravel::Result<Result<Value, Error>> {
        let response = match request
            .token(&self.api_key)
            .header("Accept", "application/json")
            .timeout(Duration::from_secs(8))
            .stream()
            .await
        {
            Ok(response) => response,
            Err(error) => return Ok(Err(Error::Request(error.to_string()))),
        };
        let status = response.status();
        let mut chunks = response.chunks();
        let mut body = Vec::new();
        while body.len() < MAX_ANSWER {
            match chunks.try_next().await {
                Ok(Some(chunk)) => body.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(error) => return Ok(Err(Error::Request(error.to_string()))),
            }
        }
        let envelope: Value = match serde_json::from_slice(&body) {
            Ok(envelope) if body.len() < MAX_ANSWER => envelope,
            _ => return Ok(Err(Error::Request(format!("status {status}, unreadable answer")))),
        };
        if envelope["success"] != Value::Bool(true) {
            if matches!(status.as_u16(), 400 | 401 | 403 | 422) && envelope["success"] == Value::Bool(false) {
                return Ok(Err(Error::Rejected));
            }
            return Ok(Err(Error::Request(
                envelope["message"].as_str().unwrap_or_default().to_string(),
            )));
        }
        Ok(Ok(envelope["data"].clone()))
    }
}

/// Far above any real answer: a longer one is dropped, not held in memory.
const MAX_ANSWER: usize = 2 << 20;

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// The HMAC TriPay puts on a callback (tests and tooling).
pub async fn tripay_signature(body: &[u8]) -> laravel::Result<String> {
    Ok(Tripay::load().await?.sign(body))
}
