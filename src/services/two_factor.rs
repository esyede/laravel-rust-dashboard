//! Two-factor authentication: a TOTP app code, single-use recovery codes and
//! passkeys, for members and admins alike.

use base64::Engine;
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use laravel::db::{self, col, values};
use laravel::model::update;
use laravel::time::Timestamp;
use rand::RngCore;
use sha1::Sha1;

use crate::models::{Admin, Passkey, User};
use crate::services::auth::hash_token;
use crate::services::notifications;
use crate::services::settings::Settings;
use crate::support::sql::write_once;

/// Why a two-factor step failed; each is a lang key.
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("auth.two_factor.not_enabled")]
    NotEnabled,
    #[error("auth.two_factor.not_pending")]
    NotPending,
    #[error("auth.two_factor.invalid_code")]
    InvalidCode,
    #[error("auth.two_factor.already_enabled")]
    AlreadyOn,
}

impl Error {
    pub fn lang_key(&self) -> String {
        self.to_string()
    }
}

/// The TOTP step length in seconds (RFC 6238 default).
const PERIOD: i64 = 30;

/// Single-use codes per batch.
const RECOVERY_CODES: usize = 8;

/// The 2FA state of a member or an admin.
pub enum Account {
    User(User),
    Admin(Admin),
}

impl Account {
    pub fn kind(&self) -> &'static str {
        match self {
            Account::User(_) => "user",
            Account::Admin(_) => "admin",
        }
    }

    fn table(&self) -> &'static str {
        match self {
            Account::User(_) => "users",
            Account::Admin(_) => "admins",
        }
    }

    pub fn id(&self) -> u64 {
        match self {
            Account::User(user) => user.id,
            Account::Admin(admin) => admin.id,
        }
    }

    pub fn email(&self) -> &str {
        match self {
            Account::User(user) => &user.email,
            Account::Admin(admin) => &admin.email,
        }
    }

    fn secret(&self) -> Option<String> {
        let secret = match self {
            Account::User(user) => user.totp_secret.as_ref(),
            Account::Admin(admin) => admin.totp_secret.as_ref(),
        };
        secret
            .map(|secret| secret.to_string())
            .filter(|secret| !secret.is_empty())
    }

    fn confirmed_at(&self) -> Option<Timestamp> {
        match self {
            Account::User(user) => user.totp_confirmed_at,
            Account::Admin(admin) => admin.totp_confirmed_at,
        }
    }

    pub fn confirmed(&self) -> bool {
        self.confirmed_at().is_some()
    }

    fn codes(&self) -> Vec<String> {
        let codes = match self {
            Account::User(user) => user.recovery_codes.as_ref(),
            Account::Admin(admin) => admin.recovery_codes.as_ref(),
        };
        codes.map(|codes| codes.0.clone()).unwrap_or_default()
    }

    /// Writes the 2FA columns, and only those: a full save would write back
    /// the rest of the account as read at the start of the request.
    async fn save(
        &mut self,
        secret: Option<String>,
        confirmed_at: Option<Timestamp>,
        codes: Option<Vec<String>>,
    ) -> laravel::Result<()> {
        let codes = codes.map(db::Json);
        match self {
            Account::User(user) => {
                update!(user {
                    totp_secret: secret,
                    totp_confirmed_at: confirmed_at,
                    recovery_codes: codes
                })
                .await?;
            }
            Account::Admin(admin) => {
                update!(admin {
                    totp_secret: secret,
                    totp_confirmed_at: confirmed_at,
                    recovery_codes: codes
                })
                .await?;
            }
        }
        Ok(())
    }

    /// The account read again under a row lock, inside a transaction.
    pub(crate) async fn locked(&self) -> laravel::Result<Option<Account>> {
        Ok(match self {
            Account::User(user) => User::query()
                .filter(User::id.eq(user.id))
                .lock_for_update()
                .first()
                .await?
                .map(Account::User),
            Account::Admin(admin) => Admin::query()
                .filter(Admin::id.eq(admin.id))
                .lock_for_update()
                .first()
                .await?
                .map(Account::Admin),
        })
    }

    /// The account's passkeys, oldest first.
    pub async fn passkeys(&self) -> laravel::Result<Vec<Passkey>> {
        let owner = match self {
            Account::User(user) => Passkey::user_id.eq(user.id),
            Account::Admin(admin) => Passkey::admin_id.eq(admin.id),
        };
        Passkey::query().filter(owner).order_by(Passkey::id.asc()).get().await
    }

    /// Loads the account behind a pending challenge.
    pub async fn find(kind: &str, id: u64) -> laravel::Result<Option<Self>> {
        Ok(match kind {
            "admin" => Admin::find(id).await?.map(Account::Admin),
            _ => User::find(id).await?.map(Account::User),
        })
    }
}

/// Whether the 2FA feature is on at all. It ships off: the switch hides
/// enrolment only, an armed account keeps its factors.
pub fn available(settings: &Settings) -> bool {
    settings.bool("security.two_factor_enabled")
}

/// A pending setup: the raw secret and its QR code as a data URI.
pub struct Setup {
    pub secret: String,
    pub qr: String,
}

/// Mints a fresh secret, stored encrypted and unconfirmed until `confirm`.
pub async fn setup(account: &mut Account) -> laravel::Result<Result<Setup, Error>> {
    if account.confirmed() {
        return Ok(Err(Error::AlreadyOn));
    }
    let mut bytes = [0u8; 20];
    rand::thread_rng().fill_bytes(&mut bytes);
    let secret = BASE32_NOPAD.encode(&bytes);
    // Re-checked under the lock: a setup page left open must not replace
    // a secret confirmed from another tab, which would turn 2FA off.
    let saved = db::transaction(async |_| {
        if account.locked().await?.is_none_or(|fresh| fresh.confirmed()) {
            return Ok(Err(Error::AlreadyOn));
        }
        account.save(Some(secret.clone()), None, None).await?;
        Ok(Ok(()))
    })
    .await?;
    if let Err(error) = saved {
        return Ok(Err(error));
    }
    Ok(Ok(Setup {
        qr: qr(&otpauth_url(&issuer().await?, account.email(), &secret)),
        secret,
    }))
}

/// The unconfirmed secret again after a wrong confirm code, so the entry
/// already scanned keeps working.
pub async fn pending_setup(account: &Account) -> laravel::Result<Result<Setup, Error>> {
    if account.confirmed() {
        return Ok(Err(Error::AlreadyOn));
    }
    let Some(secret) = account.secret() else {
        return Ok(Err(Error::NotPending));
    };
    Ok(Ok(Setup {
        qr: qr(&otpauth_url(&issuer().await?, account.email(), &secret)),
        secret,
    }))
}

async fn issuer() -> laravel::Result<String> {
    Ok(Settings::load().await?.string("app.name"))
}

/// Checks the first code before arming 2FA; returns the recovery codes,
/// shown exactly once.
pub async fn confirm(account: &mut Account, code: &str) -> laravel::Result<Result<Vec<String>, Error>> {
    let Some(secret) = account.secret() else {
        return Ok(Err(Error::NotPending));
    };
    if let Err(error) = accept_code(account, &secret, code).await? {
        return Ok(Err(error));
    }
    let (raws, hashes) = mint_recovery_codes();
    // A setup run meanwhile (another tab) replaced the secret the code was
    // checked against; that one is armed only by its own code.
    let saved = db::transaction(async |_| {
        let Some(fresh) = account.locked().await? else {
            return Ok(Err(Error::NotPending));
        };
        if fresh.confirmed() {
            return Ok(Err(Error::AlreadyOn));
        }
        if fresh.secret().as_deref() != Some(secret.as_str()) {
            return Ok(Err(Error::NotPending));
        }
        account
            .save(
                Some(secret.clone()),
                Some(Timestamp::from(laravel::now())),
                Some(hashes),
            )
            .await?;
        Ok(Ok(()))
    })
    .await?;
    if let Err(error) = saved {
        return Ok(Err(error));
    }
    Ok(Ok(raws))
}

/// Checks a code against the armed secret (one step either way).
pub async fn verify(account: &Account, code: &str) -> laravel::Result<Result<(), Error>> {
    let (Some(secret), true) = (account.secret(), account.confirmed()) else {
        return Ok(Err(Error::NotEnabled));
    };
    accept_code(account, &secret, code).await
}

/// The code of `secret` at `unix` seconds.
pub fn code_at(secret: &str, unix: i64) -> Option<String> {
    let key = BASE32_NOPAD.decode(secret.trim_end_matches('=').as_bytes()).ok()?;
    let mut mac = Hmac::<Sha1>::new_from_slice(&key).ok()?;
    mac.update(&((unix / PERIOD) as u64).to_be_bytes());
    let hash = mac.finalize().into_bytes();
    let offset = (hash[19] & 0x0f) as usize;
    let value = u32::from_be_bytes([
        hash[offset] & 0x7f,
        hash[offset + 1],
        hash[offset + 2],
        hash[offset + 3],
    ]);
    Some(format!("{:06}", value % 1_000_000))
}

/// Validates a code and burns its time step, so a code seen in transit
/// cannot be replayed inside its window.
async fn accept_code(account: &Account, secret: &str, code: &str) -> laravel::Result<Result<(), Error>> {
    let code = code.trim();
    let now = laravel::now().timestamp().as_second();
    let step = [-1, 0, 1]
        .into_iter()
        .map(|offset| now + offset * PERIOD)
        .filter(|at| code_at(secret, *at).is_some_and(|expected| constant_eq(&expected, code)))
        .map(|at| at / PERIOD)
        .next_back();
    let Some(step) = step else {
        return Ok(Err(Error::InvalidCode));
    };
    let burnt = write_once(
        db::table(account.table())
            .filter(col("id").eq(account.id()) & col("totp_last_step").lt(step))
            .update(values! { totp_last_step: step }),
    )
    .await?;
    Ok(if burnt == 0 { Err(Error::InvalidCode) } else { Ok(()) })
}

fn constant_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// Spends one recovery code, under a row lock on a fresh read.
pub async fn verify_recovery(account: &mut Account, code: &str) -> laravel::Result<Result<(), Error>> {
    if account.secret().is_none() || !account.confirmed() {
        return Ok(Err(Error::NotEnabled));
    }
    let hash = hash_token(&code.trim().to_lowercase());
    if !account.codes().contains(&hash) {
        return Ok(Err(Error::InvalidCode));
    }
    let (table, id) = (account.table(), account.id());
    let spent: Option<Vec<String>> = db::transaction(async |_| {
        let stored: Option<db::Json<Vec<String>>> = db::table(table)
            .filter(col("id").eq(id))
            .lock_for_update()
            .value("recovery_codes")
            .await?
            .flatten();
        let mut codes = stored.map(|codes| codes.0).unwrap_or_default();
        let Some(index) = codes.iter().position(|stored| *stored == hash) else {
            return Ok(None);
        };
        codes.remove(index);
        db::table(table)
            .filter(col("id").eq(id))
            .update(values! { recovery_codes: db::Json(codes.clone()) })
            .await?;
        Ok(Some(codes))
    })
    .await?;
    let Some(remaining) = spent else {
        return Ok(Err(Error::InvalidCode));
    };
    match account {
        Account::User(user) => user.recovery_codes = Some(db::Json(remaining)),
        Account::Admin(admin) => admin.recovery_codes = Some(db::Json(remaining)),
    }
    Ok(Ok(()))
}

/// A fresh batch of recovery codes; the old ones stop working. Needs a
/// current app code: a session alone must not mint codes.
pub async fn regenerate_recovery(account: &mut Account, code: &str) -> laravel::Result<Result<Vec<String>, Error>> {
    if account.secret().is_none() || !account.confirmed() {
        return Ok(Err(Error::NotEnabled));
    }
    if verify(account, code).await?.is_err() {
        return Ok(Err(Error::InvalidCode));
    }
    let (raws, hashes) = mint_recovery_codes();
    // Re-checked under the lock: a disable from another tab meanwhile must
    // not be undone by writing back the secret this request loaded.
    let loaded = account.secret();
    let saved = db::transaction(async |_| {
        let Some(fresh) = account.locked().await? else {
            return Ok(Err(Error::NotEnabled));
        };
        if !fresh.confirmed() || fresh.secret() != loaded {
            return Ok(Err(Error::NotEnabled));
        }
        account.save(fresh.secret(), fresh.confirmed_at(), Some(hashes)).await?;
        Ok(Ok(()))
    })
    .await?;
    if let Err(error) = saved {
        return Ok(Err(error));
    }
    Ok(Ok(raws))
}

/// Turns 2FA off, with an app or a recovery code; the passkeys go too.
pub async fn disable(account: &mut Account, code: &str) -> laravel::Result<Result<(), Error>> {
    if !account.confirmed() {
        return Ok(Err(Error::NotEnabled));
    }
    if verify(account, code).await?.is_err() && verify_recovery(account, code).await?.is_err() {
        return Ok(Err(Error::InvalidCode));
    }
    db::transaction(async |_| {
        account.save(None, None, None).await?;
        for passkey in account.passkeys().await? {
            passkey.delete().await?;
        }
        Ok(())
    })
    .await?;
    if let Account::User(user) = account {
        notifications::notify(
            user,
            "security.2fa_disabled",
            &[],
            Some(serde_json::json!({ "url": "/settings/two-factor" })),
        )
        .await;
    }
    Ok(Ok(()))
}

/// Eight raw codes and their SHA-256 hashes.
fn mint_recovery_codes() -> (Vec<String>, Vec<String>) {
    (0..RECOVERY_CODES)
        .map(|_| {
            let mut bytes = [0u8; 8];
            rand::thread_rng().fill_bytes(&mut bytes);
            let raw = hex::encode(bytes);
            let hash = hash_token(&raw);
            (raw, hash)
        })
        .unzip()
}

/// `otpauth://totp/Issuer:email?…` as authenticator apps read it.
pub fn otpauth_url(issuer: &str, email: &str, secret: &str) -> String {
    format!(
        "otpauth://totp/{}:{}?algorithm=SHA1&digits=6&issuer={}&period=30&secret={secret}",
        encode(issuer),
        encode(email),
        encode(issuer)
    )
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'@' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The link as a QR code image (data URI).
fn qr(link: &str) -> String {
    let svg = qrcode::QrCode::new(link.as_bytes())
        .map(|code| {
            code.render::<qrcode::render::svg::Color>()
                .min_dimensions(256, 256)
                .quiet_zone(false)
                .build()
        })
        .unwrap_or_default();
    format!(
        "data:image/svg+xml;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(svg)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_follow_rfc_6238() {
        // RFC 6238 appendix B, SHA-1 seed "12345678901234567890", 6 digits.
        let secret = BASE32_NOPAD.encode(b"12345678901234567890");
        assert_eq!(code_at(&secret, 59).as_deref(), Some("287082"));
        assert_eq!(code_at(&secret, 1_111_111_109).as_deref(), Some("081804"));
        assert_eq!(code_at(&secret, 2_000_000_000).as_deref(), Some("279037"));
    }

    #[test]
    fn the_otpauth_link_names_issuer_and_account() {
        assert_eq!(
            otpauth_url("Acme Cloud", "a@b.test", "ABC"),
            "otpauth://totp/Acme%20Cloud:a@b.test?algorithm=SHA1&digits=6&issuer=Acme%20Cloud&period=30&secret=ABC"
        );
    }
}
