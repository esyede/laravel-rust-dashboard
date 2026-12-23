//! Devices: every member sign-in is a row in user_devices and the session
//! keeps its id. Members see their devices and sign any of them out; a
//! signed-out device's session ends on its next request. A sign-in from a
//! browser + OS pair the account never used sends an email and a
//! notification with a one-time "this wasn't me" link. Impersonation never
//! touches devices.

use laravel::cache::{self, LockTimeout};
use laravel::db::{self, col, values};
use laravel::model::create;
use laravel::prelude::*;

use crate::models::{User, UserDevice};
use crate::services::auth::{generate_token, hash_token};
use crate::services::mail;
use crate::services::notifications::notify;
use crate::services::settings::Settings;
use crate::support::timezones;

/// The session key holding the member's device row id.
pub const SESSION_KEY: &str = "device.id";

/// How often `last_seen_at` is written, in seconds.
const SEEN_EVERY: i64 = 5 * 60;

/// "Chrome · macOS".
pub fn name(row: &UserDevice) -> String {
    format!("{} · {}", row.browser, row.os)
}

/// Records a sign-in on this request's device and remembers it in the
/// session. `alert` mails about a browser + OS pair new to an account that
/// already had devices (never on the very first sign-in).
pub async fn register(request: &Request, user: &User, alert: bool) -> laravel::Result<UserDevice> {
    let ua = request.header("User-Agent").unwrap_or_default().to_string();
    let (browser, os) = parse_user_agent(&ua);
    let fingerprint = format!("{browser}|{os}");
    // Sign-ins of one account run one at a time, so the counts and the
    // limit see each other's rows.
    let (row, is_new_pair) = db::transaction(async |_| {
        User::query()
            .filter(User::id.eq(user.id))
            .lock_for_update()
            .first()
            .await?;
        let known = UserDevice::query()
            .filter(UserDevice::user_id.eq(user.id) & UserDevice::fingerprint.eq(&fingerprint))
            .count()
            .await?;
        let seen = UserDevice::query()
            .filter(UserDevice::user_id.eq(user.id))
            .count()
            .await?;
        let row = create!(UserDevice {
            user_id: user.id,
            browser: browser,
            os: os,
            fingerprint: &fingerprint,
            user_agent: truncate(&ua, 1000),
            ip: request.ip().to_string(),
            last_seen_at: laravel::now()
        })
        .await?;
        enforce_limit(user, row.id).await?;
        Ok((row, seen > 0 && known == 0))
    })
    .await?;
    request.session()?.put(SESSION_KEY, row.id);
    if alert && is_new_pair {
        let raw = issue_revoke_token(&row).await?;
        send_alert(user, &row, &raw).await;
    }
    Ok(row)
}

async fn issue_revoke_token(row: &UserDevice) -> laravel::Result<String> {
    let (raw, hash) = generate_token();
    db::table("user_devices")
        .filter(col("id").eq(row.id))
        .update(values! { revoke_token_hash: hash })
        .await?;
    Ok(raw)
}

/// The email and the notification; a failure never blocks the sign-in.
async fn send_alert(user: &User, row: &UserDevice, raw: &str) {
    let zone = match Settings::load().await {
        Ok(settings) => settings.member_zone(&user.timezone),
        Err(_) => timezones::display_zone(&user.timezone, ""),
    };
    let time = row
        .created_at
        .in_tz(&zone)
        .map(|at| format!("{} {zone}", at.strftime("%Y-%m-%d %H:%M:%S")))
        .unwrap_or_default();
    let data = [
        ("device", name(row)),
        ("ip", row.ip.clone()),
        ("time", time),
        ("link", crate::support::links::mailed(&format!("/devices/revoke/{raw}"))),
    ];
    if let Err(error) = mail::send("auth.new_device", &user.locale, &user.email, &data).await {
        tracing::error!(%error, "new device mail");
    }
    notify(
        user,
        "security.new_device",
        &[("device", name(row)), ("ip", row.ip.clone())],
        Some(serde_json::json!({ "url": "/settings/devices" })),
    )
    .await;
}

/// Signs out the least recently used devices beyond `limits.devices`
/// (0 = unlimited), never the one just registered.
async fn enforce_limit(user: &User, keep: u64) -> laravel::Result<()> {
    let limit = Settings::load().await?.int("limits.devices");
    if limit <= 0 {
        return Ok(());
    }
    let others: Vec<UserDevice> = active(user).await?.into_iter().filter(|row| row.id != keep).collect();
    let surplus: Vec<u64> = others.iter().skip(limit as usize - 1).map(|row| row.id).collect();
    if !surplus.is_empty() {
        db::table("user_devices")
            .filter(col("id").is_in(surplus))
            .update(values! { revoked_at: laravel::now().timestamp(), revoke_token_hash: None::<String> })
            .await?;
    }
    Ok(())
}

/// Registers a session that has no device yet.
async fn register_session(request: &Request, user: &User) -> laravel::Result<()> {
    let session_id = request.session()?.id();
    let registered = once_per_session(&session_id, async || Ok(register(request, user, false).await?.id)).await?;
    if let Some(id) = registered {
        request.session()?.put(SESSION_KEY, id);
    }
    Ok(())
}

/// Runs `register` once for a session and hands every request of it the
/// same device id: a session's first requests may run together, and the
/// session each one saves is its own copy, so the id is shared through
/// the cache under a lock on the session. `None` when another request of
/// the session is still at it (the next one picks the device up).
pub async fn once_per_session<F, Fut>(session_id: &str, register: F) -> laravel::Result<Option<u64>>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = laravel::Result<u64>>,
{
    let key = format!("device:session:{}", hash_token(session_id));
    let registered = cache::lock(&format!("{key}:lock"), 10.seconds())?
        .block(5.seconds())
        .get(async || {
            if let Some(id) = cache::get::<u64>(&key).await? {
                return Ok(id);
            }
            let id = register().await?;
            cache::put(&key, &id, 10.minutes()).await?;
            Ok(id)
        })
        .await;
    match registered {
        Ok(id) => Ok(Some(id)),
        Err(error) if error.is::<LockTimeout>() => Ok(None),
        Err(error) => Err(error),
    }
}

/// Runs on every member request: false means the device was signed out. A
/// session from before devices were tracked is registered quietly.
pub async fn check(request: &Request, user: &User) -> laravel::Result<bool> {
    let Some(id) = request.session()?.get::<u64>(SESSION_KEY) else {
        register_session(request, user).await?;
        return Ok(true);
    };
    let row = UserDevice::first_where(UserDevice::id.eq(id) & UserDevice::user_id.eq(user.id)).await?;
    let Some(row) = row.filter(|row| row.revoked_at.is_none()) else {
        return Ok(false);
    };
    let now = laravel::now().timestamp();
    if row
        .last_seen_at
        .is_none_or(|at| now.as_second() - at.as_second() > SEEN_EVERY)
    {
        db::table("user_devices")
            .filter(col("id").eq(row.id))
            .update(values! { last_seen_at: now, ip: request.ip().to_string() })
            .await?;
    }
    Ok(true)
}

/// The session's device row id.
pub fn current(request: &Request) -> Option<u64> {
    request.session().ok()?.get::<u64>(SESSION_KEY)
}

/// The member's signed-in devices, most recently used first.
pub async fn active(user: &User) -> laravel::Result<Vec<UserDevice>> {
    UserDevice::query()
        .filter(UserDevice::user_id.eq(user.id) & UserDevice::revoked_at.is_null())
        .order_by(UserDevice::last_seen_at.desc())
        .order_by(UserDevice::id.desc())
        .get()
        .await
}

/// Signs one of the member's devices out.
pub async fn revoke_one(user: &User, id: u64) -> laravel::Result<Option<UserDevice>> {
    let row = UserDevice::first_where(
        UserDevice::id.eq(id) & UserDevice::user_id.eq(user.id) & UserDevice::revoked_at.is_null(),
    )
    .await?;
    if let Some(row) = &row {
        revoke(row).await?;
    }
    Ok(row)
}

/// Signs out every device of the member but `keep`; returns how many.
pub async fn revoke_others(user: &User, keep: Option<u64>) -> laravel::Result<usize> {
    let count = db::table("user_devices")
        .filter(col("user_id").eq(user.id) & col("revoked_at").is_null() & col("id").ne(keep.unwrap_or_default()))
        .update(values! { revoked_at: laravel::now().timestamp(), revoke_token_hash: None::<String> })
        .await?;
    Ok(count as usize)
}

/// The active device behind a "this wasn't me" link.
pub async fn find_by_token(raw: &str) -> laravel::Result<Option<UserDevice>> {
    UserDevice::first_where(UserDevice::revoke_token_hash.eq(hash_token(raw)) & UserDevice::revoked_at.is_null()).await
}

/// Signs out the device behind a "this wasn't me" link.
pub async fn revoke_one_by_token(row: &UserDevice) -> laravel::Result<()> {
    revoke(row).await
}

async fn revoke(row: &UserDevice) -> laravel::Result<()> {
    db::table("user_devices")
        .filter(col("id").eq(row.id))
        .update(values! { revoked_at: laravel::now().timestamp(), revoke_token_hash: None::<String> })
        .await?;
    Ok(())
}

/// The browser and OS of a User-Agent. Order matters: Edge and Opera also
/// claim Chrome, Chrome claims Safari.
pub fn parse_user_agent(ua: &str) -> (String, String) {
    let browser = [
        ("Edge", &["Edg/", "Edge/", "EdgA/", "EdgiOS/"][..]),
        ("Opera", &["OPR/", "Opera"]),
        ("Samsung Internet", &["SamsungBrowser/"]),
        ("Firefox", &["Firefox/", "FxiOS/"]),
        ("Chrome", &["Chrome/", "CriOS/"]),
        ("Safari", &["Safari/"]),
    ]
    .iter()
    .find(|(_, marks)| marks.iter().any(|mark| ua.contains(mark)))
    .map(|(name, _)| name.to_string())
    .unwrap_or_else(|| {
        if !ua.trim().is_empty() && !ua.contains("Mozilla") {
            // Scripts and HTTP clients: their product token ("curl").
            truncate(ua.split('/').next().unwrap_or_default(), 40)
        } else {
            "Unknown".into()
        }
    });
    let os = [
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("Windows", "Windows"),
        ("CrOS", "ChromeOS"),
        ("Mac OS X", "macOS"),
        ("Macintosh", "macOS"),
        ("Linux", "Linux"),
    ]
    .iter()
    .find(|(mark, _)| ua.contains(mark))
    .map_or("Unknown", |(_, os)| os)
    .to_string();
    (browser, os)
}

fn truncate(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::parse_user_agent;

    #[test]
    fn user_agents_name_browser_and_os() {
        let chrome_mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";
        assert_eq!(parse_user_agent(chrome_mac), ("Chrome".into(), "macOS".into()));
        let edge = "Mozilla/5.0 (Windows NT 10.0) AppleWebKit/537.36 Chrome/120.0 Safari/537.36 Edg/120.0";
        assert_eq!(parse_user_agent(edge), ("Edge".into(), "Windows".into()));
        assert_eq!(parse_user_agent("curl/8.4.0"), ("curl".into(), "Unknown".into()));
        assert_eq!(parse_user_agent(""), ("Unknown".into(), "Unknown".into()));
    }
}
