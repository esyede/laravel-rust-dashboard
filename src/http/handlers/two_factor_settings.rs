//! `/settings/two-factor` and `/admin/settings/two-factor`: arm, confirm and
//! disarm the app code, renew recovery codes and manage passkeys. Members
//! and admins share the flow; only the base path, the page and the activity
//! actor differ.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::{Value, json};

use crate::http::middleware::resolve_locale;
use crate::models::{Admin, User};
use crate::services::passkeys::{self, Ceremony};
use crate::services::settings::{self, Settings};
use crate::services::two_factor::{self, Account};
use crate::services::{activity, two_factor::Error};
use crate::support::{lang, timezones};

const SETUP: &str = "two_factor.setup";
const RECOVERY: &str = "two_factor.recovery_codes";
const CEREMONY: &str = "passkey_register";

/// Which side of the app a request is on.
struct Side {
    base: &'static str,
    page: &'static str,
}

const MEMBER: Side = Side {
    base: "/settings/two-factor",
    page: "settings.two_factor",
};
const ADMIN: Side = Side {
    base: "/admin/settings/two-factor",
    page: "admin.two_factor",
};

async fn log(request: &Request, account: &Account, action: &str, properties: Option<Value>) {
    match account {
        Account::User(user) => {
            let mut entry = activity::Entry::user(action, user.id);
            entry.properties = properties;
            activity::log(request, user.id, entry).await;
        }
        Account::Admin(admin) => {
            let mut entry = activity::Entry::admin(action, admin.id);
            entry.properties = properties;
            activity::log_admin(request, admin.id, entry).await;
        }
    }
}

/// The page is there while 2FA is offered or the account relies on it.
async fn ensure_reachable(account: &Account) -> laravel::Result<()> {
    let settings = Settings::load().await?;
    if !(account.confirmed()
        || two_factor::available(&settings)
        || matches!(account, Account::Admin(_)) && settings.admin_mfa_required())
    {
        laravel::abort!(404);
    }
    Ok(())
}

async fn show(account: Account, side: Side, session: &Session) -> laravel::Result<Response> {
    ensure_reachable(&account).await?;
    let settings = Settings::load().await?;
    let zone = match &account {
        Account::User(user) => settings.member_zone(&user.timezone),
        Account::Admin(_) => timezones::display_zone("", &settings.string("app.display_timezone")),
    };
    let passkeys = account.passkeys().await?;
    Ok(view(
        side.page,
        data! {
            base => side.base,
            confirmed => account.confirmed(),
            can_disable => !matches!(account, Account::Admin(_)) || !settings::deployment_requires_admin_mfa(),
            setup => session.get::<Value>(SETUP),
            recovery_codes => session.get::<Vec<String>>(RECOVERY).unwrap_or_default(),
            passkeys_enabled => passkeys::enabled(&settings),
            passkeys,
            tz => zone,
        },
    )
    .with_header("Cache-Control", "no-store")
    .into_response())
}

#[laravel::input]
#[validate(anyone)]
pub struct Code {
    #[validate(max_length(64))]
    code: Option<String>,
}

impl Code {
    fn code(&self) -> &str {
        self.code.as_deref().unwrap_or_default().trim()
    }
}

/// Starts the setup (no code) or confirms it (with a code).
async fn enable(mut account: Account, side: Side, input: ValidRequest<Code>) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let session = request.session()?;
    let settings = Settings::load().await?;
    if !(two_factor::available(&settings) || matches!(account, Account::Admin(_)) && settings.admin_mfa_required()) {
        laravel::abort!(404);
    }
    if form.code().is_empty() {
        match two_factor::setup(&mut account).await? {
            Ok(setup) => session.flash(SETUP, json!({ "qr": setup.qr, "secret": setup.secret })),
            Err(Error::AlreadyOn) => session.flash("flash.error", Error::AlreadyOn.lang_key()),
            Err(_) => session.flash("flash.error", "app.errors.server"),
        }
        return Ok(Redirect::to(side.base));
    }
    match two_factor::confirm(&mut account, form.code()).await? {
        Ok(codes) => {
            log(&request, &account, "2fa.enabled", None).await;
            session.flash(RECOVERY, codes);
            session.flash("flash.success", "settings.two_factor.enabled");
        }
        Err(error) => {
            session.flash("flash.error", error.lang_key());
            // Keep the same QR on screen: it is already scanned.
            if let Ok(setup) = two_factor::pending_setup(&account).await? {
                session.flash(SETUP, json!({ "qr": setup.qr, "secret": setup.secret }));
            }
        }
    }
    Ok(Redirect::to(side.base))
}

async fn disable(mut account: Account, side: Side, input: ValidRequest<Code>) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let session = request.session()?;
    ensure_reachable(&account).await?;
    if matches!(account, Account::Admin(_)) && settings::deployment_requires_admin_mfa() {
        laravel::abort!(403);
    }
    match two_factor::disable(&mut account, form.code()).await? {
        Ok(()) => {
            log(&request, &account, "2fa.disabled", None).await;
            session.flash("flash.success", "settings.two_factor.disabled");
        }
        Err(error) => session.flash("flash.error", error.lang_key()),
    }
    Ok(Redirect::to(side.base))
}

async fn regenerate(mut account: Account, side: Side, input: ValidRequest<Code>) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let session = request.session()?;
    ensure_reachable(&account).await?;
    match two_factor::regenerate_recovery(&mut account, form.code()).await? {
        Ok(codes) => {
            session.flash(RECOVERY, codes);
            session.flash("flash.success", "settings.two_factor.recovery_generated");
        }
        Err(error) => session.flash("flash.error", error.lang_key()),
    }
    Ok(Redirect::to(side.base))
}

/// A JSON error for app.js, translated.
pub async fn json_error(request: &Request, status: u16, key: &str) -> laravel::Result<Response> {
    let locale = resolve_locale(request).await;
    let mut response = Json(json!({ "error": lang::get(&locale, key) })).into_response();
    *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
    Ok(response)
}

pub fn options_response(options: Value) -> Response {
    Json(json!({ "options": options }))
        .into_response()
        .with_header("Cache-Control", "no-store")
}

/// Starts adding a passkey. It needs a current app code: a session alone
/// must not add a factor that would then pass the sign-in challenge.
async fn passkey_options(account: Account, input: ValidRequest<Code>) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    if !passkeys::enabled(&Settings::load().await?) {
        return json_error(&request, 404, "app.errors.not_found_title").await;
    }
    if two_factor::verify(&account, form.code()).await?.is_err() {
        return json_error(&request, 422, &Error::InvalidCode.lang_key()).await;
    }
    match passkeys::begin_registration(&account).await? {
        Ok((options, ceremony)) => {
            request.session()?.put(CEREMONY, serde_json::to_string(&ceremony)?);
            Ok(options_response(options))
        }
        Err(error) => json_error(&request, 422, &error.to_string()).await,
    }
}

#[laravel::input]
#[validate(anyone)]
pub struct NewPasskey {
    #[validate(max_length(20000))]
    credential: Option<String>,
    #[validate(max_length(255))]
    name: Option<String>,
}

async fn passkey_store(account: Account, side: Side, input: ValidRequest<NewPasskey>) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    if !passkeys::enabled(&Settings::load().await?) {
        return json_error(&request, 404, "app.errors.not_found_title").await;
    }
    let session = request.session()?;
    let ceremony: Option<Ceremony> = session
        .pull::<String>(CEREMONY)
        .and_then(|state| serde_json::from_str(&state).ok());
    let credential = form.credential.unwrap_or_default();
    let name = form.name.unwrap_or_default();
    match passkeys::finish_registration(&account, ceremony, &credential, &name).await? {
        Ok(passkey) => {
            log(
                &request,
                &account,
                "2fa.passkey_added",
                Some(json!({ "passkey": passkey.name })),
            )
            .await;
            session.flash("flash.success", "settings.two_factor.passkey_added");
        }
        Err(error) => session.flash("flash.error", error.to_string()),
    }
    Ok(Json(json!({ "redirect": side.base })).into_response())
}

/// Removes one passkey; the app code stays the second factor. Like adding
/// one, it takes a current code: a stolen session alone must not strip the
/// owner's factors.
async fn passkey_destroy(
    account: Account,
    side: Side,
    id: u64,
    input: ValidRequest<Code>,
) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let session = request.session()?;
    if two_factor::verify(&account, form.code()).await?.is_err() {
        session.flash("flash.error", Error::InvalidCode.lang_key());
        return Ok(Redirect::to(side.base));
    }
    match passkeys::delete(&account, id).await? {
        Ok(passkey) => {
            log(
                &request,
                &account,
                "2fa.passkey_removed",
                Some(json!({ "passkey": passkey.name })),
            )
            .await;
            session.flash("flash.success", "settings.two_factor.passkey_removed");
        }
        Err(error) => session.flash("flash.error", error.to_string()),
    }
    Ok(Redirect::to(side.base))
}

pub async fn member_show(Authenticated(user): Authenticated<User>, session: Session) -> laravel::Result<Response> {
    show(Account::User(user), MEMBER, &session).await
}

pub async fn member_enable(
    Authenticated(user): Authenticated<User>,
    input: ValidRequest<Code>,
) -> laravel::Result<Redirect> {
    enable(Account::User(user), MEMBER, input).await
}

pub async fn member_disable(
    Authenticated(user): Authenticated<User>,
    input: ValidRequest<Code>,
) -> laravel::Result<Redirect> {
    disable(Account::User(user), MEMBER, input).await
}

pub async fn member_recovery_codes(
    Authenticated(user): Authenticated<User>,
    input: ValidRequest<Code>,
) -> laravel::Result<Redirect> {
    regenerate(Account::User(user), MEMBER, input).await
}

pub async fn member_passkey_options(
    Authenticated(user): Authenticated<User>,
    input: ValidRequest<Code>,
) -> laravel::Result<Response> {
    passkey_options(Account::User(user), input).await
}

pub async fn member_passkey_store(
    Authenticated(user): Authenticated<User>,
    input: ValidRequest<NewPasskey>,
) -> laravel::Result<Response> {
    passkey_store(Account::User(user), MEMBER, input).await
}

pub async fn member_passkey_destroy(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<u64>,
    input: ValidRequest<Code>,
) -> laravel::Result<Redirect> {
    passkey_destroy(Account::User(user), MEMBER, id, input).await
}

pub async fn admin_show(Authenticated(admin): Authenticated<Admin>, session: Session) -> laravel::Result<Response> {
    show(Account::Admin(admin), ADMIN, &session).await
}

pub async fn admin_enable(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<Code>,
) -> laravel::Result<Redirect> {
    enable(Account::Admin(admin), ADMIN, input).await
}

pub async fn admin_disable(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<Code>,
) -> laravel::Result<Redirect> {
    disable(Account::Admin(admin), ADMIN, input).await
}

pub async fn admin_recovery_codes(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<Code>,
) -> laravel::Result<Redirect> {
    regenerate(Account::Admin(admin), ADMIN, input).await
}

pub async fn admin_passkey_options(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<Code>,
) -> laravel::Result<Response> {
    passkey_options(Account::Admin(admin), input).await
}

pub async fn admin_passkey_store(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<NewPasskey>,
) -> laravel::Result<Response> {
    passkey_store(Account::Admin(admin), ADMIN, input).await
}

pub async fn admin_passkey_destroy(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    input: ValidRequest<Code>,
) -> laravel::Result<Redirect> {
    passkey_destroy(Account::Admin(admin), ADMIN, id, input).await
}
