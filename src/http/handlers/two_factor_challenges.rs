//! `/login/2fa`: the second factor of a pending sign-in, shared by members
//! and admins. The pending account lives in the session for ten minutes;
//! five wrong answers burn it.

use laravel::auth::Auth;
use laravel::prelude::*;
use laravel::validation::ValidRequest;

use crate::http::handlers::admin::auth as admin_auth;
use crate::http::handlers::auth;
use crate::models::User;
use crate::services::activity;
use crate::services::settings::Settings;
use crate::services::two_factor::{self, Account};

const PENDING: &str = "pending_2fa";
const ATTEMPTS: &str = "pending_2fa_attempts";

/// Stores the pending account (`user` or `admin`) with the deadline and
/// the wrong answers allowed, both from Login protection when it starts.
pub async fn start(session: &Session, kind: &str, id: u64) -> laravel::Result<()> {
    let settings = Settings::load().await?;
    let deadline = laravel::now().timestamp().as_second() + settings.int("login.two_factor_minutes").max(1) * 60;
    let attempts = settings.int("login.two_factor_attempts").max(1);
    session.forget(ATTEMPTS);
    session.put(PENDING, format!("{kind}:{id}:{deadline}:{attempts}"));
    Ok(())
}

/// (kind, id, deadline, wrong answers allowed) of the stored challenge.
fn stored(session: &Session) -> Option<(String, u64, i64, u32)> {
    let raw = session.get::<String>(PENDING)?;
    let mut parts = raw.splitn(4, ':');
    Some((
        parts.next()?.to_string(),
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
}

/// The pending account, while the challenge is fresh.
pub fn pending(session: &Session) -> Option<(String, u64)> {
    let Some((kind, id, deadline, _)) = stored(session) else {
        session.forget(PENDING);
        return None;
    };
    if laravel::now().timestamp().as_second() > deadline {
        session.forget(PENDING);
        return None;
    }
    (matches!(kind.as_str(), "user" | "admin") && id > 0).then_some((kind, id))
}

pub async fn pending_account(session: &Session) -> laravel::Result<Option<Account>> {
    match pending(session) {
        Some((kind, id)) => Account::find(&kind, id).await,
        None => Ok(None),
    }
}

fn clear(session: &Session) {
    session.forget(PENDING);
    session.forget(ATTEMPTS);
}

/// Counts a wrong answer; true once the challenge is burnt.
fn record_failure(session: &Session) -> bool {
    let allowed = stored(session).map_or(1, |(.., allowed)| allowed);
    let attempts = session.get::<u32>(ATTEMPTS).unwrap_or(0) + 1;
    if attempts >= allowed {
        clear(session);
        return true;
    }
    session.put(ATTEMPTS, attempts);
    false
}

pub async fn show(session: Session) -> laravel::Result<Response> {
    let Some(account) = pending_account(&session).await? else {
        return Ok(Redirect::to("/login").into_response());
    };
    let passkey = !account.passkeys().await?.is_empty();
    Ok(view("auth.two_factor", data! { passkey })
        .with_header("Cache-Control", "no-store")
        .into_response())
}

#[laravel::input]
#[validate(anyone)]
pub struct Answer {
    #[validate(max_length(64))]
    code: Option<String>,
    use_recovery: Option<String>,
}

pub async fn store(auth_guard: Auth<User>, input: ValidRequest<Answer>) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let code = form.code.unwrap_or_default();
    let recovery = form.use_recovery.is_some_and(|v| !v.is_empty());
    let location = complete(&auth_guard, &request, "auth.two_factor.invalid_code", async |account| {
        Ok(if recovery {
            two_factor::verify_recovery(account, &code).await?.is_ok()
        } else {
            two_factor::verify(account, &code).await?.is_ok()
        })
    })
    .await?;
    Ok(Redirect::to(location))
}

/// Runs a second-factor check for the pending sign-in and says where to
/// go: the signed-in landing page, the challenge again (flashing
/// `fail_key`), or /login once the challenge is gone or burnt.
pub async fn complete(
    auth_guard: &Auth<User>,
    request: &Request,
    fail_key: &str,
    check: impl AsyncFnOnce(&mut Account) -> laravel::Result<bool>,
) -> laravel::Result<String> {
    let session = request.session()?;
    let Some(mut account) = pending_account(session).await? else {
        return Ok("/login".into());
    };
    if !check(&mut account).await? {
        let burnt = record_failure(session);
        audit(request, &account, "auth.2fa_failed").await;
        let key = if burnt {
            audit(request, &account, "auth.2fa_locked").await;
            "auth.two_factor.too_many_attempts"
        } else {
            fail_key
        };
        session.flash("flash.error", key);
        return Ok("/login/2fa".into());
    }
    clear(session);
    match account {
        Account::Admin(admin) => admin_auth::sign_in(auth_guard, request, &admin).await,
        Account::User(user) => auth::sign_in(auth_guard, request, &user).await,
    }
}

/// Records a challenge event with the pending account as the actor.
async fn audit(request: &Request, account: &Account, action: &str) {
    match account {
        Account::User(user) => activity::log(request, user.id, activity::Entry::user(action, user.id)).await,
        Account::Admin(admin) => activity::log_admin(request, admin.id, activity::Entry::admin(action, admin.id)).await,
    }
}
