//! `POST /settings/email`: mails a confirmation link to the new address
//! (PRD M5-1, I6). The change applies when that link is opened in this browser.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;

use crate::models::User;
use crate::services::settings::Settings;
use crate::services::two_factor::{self, Account};
use crate::services::{activity, auth, login_guard, mail};

#[laravel::input]
#[validate(authenticated)]
pub struct RequestEmailChange {
    #[transform(lowercase)]
    #[validate(required, email, max_length(255))]
    email: String,
    #[validate(max_length(64))]
    code: Option<String>,
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    input: ValidRequest<RequestEmailChange>,
) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let email = auth::normalize_email(&form.email);
    // Every request mails the target address: the login link's limits.
    let settings = Settings::load().await?;
    if login_guard::throttle(&email, &request.ip().to_string(), &settings)
        .await?
        .is_err()
    {
        laravel::abort!(429);
    }
    // Whoever controls the address controls the account (magic-link
    // sign-in), so a 2FA account confirms the move with a current code.
    if user.totp_confirmed_at.is_some() {
        let account = Account::User(user.clone());
        if let Err(error) = two_factor::verify(&account, form.code.as_deref().unwrap_or_default()).await? {
            session.flash("flash.error", error.lang_key());
            return Ok(Redirect::to("/settings/profile"));
        }
    }
    if User::first_where(User::email.eq(&email))
        .await?
        .is_some_and(|taken| taken.id != user.id)
    {
        session.flash("flash.error", "auth.email_change.taken");
        return Ok(Redirect::to("/settings/profile"));
    }
    let raw = auth::request_email_change(&user, &email).await?;
    let link = laravel::url::to(&format!("/login/magic/{raw}"));
    if let Err(error) = mail::send("auth.email_change", &user.locale, &email, &[("link", link)]).await {
        tracing::error!(%error, "email change mail failed");
    }
    activity::log(
        &request,
        user.id,
        activity::Entry::user("user.email_change_requested", user.id),
    )
    .await;
    session.flash("flash.success", "auth.email_change.sent");
    Ok(Redirect::to("/settings/profile"))
}
