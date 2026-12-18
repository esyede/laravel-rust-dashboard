//! `POST /settings/email`: mails a confirmation link to the new address. The
//! change applies when that link is opened in this browser.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;

use crate::models::User;
use crate::services::two_factor::{self, Account};
use crate::services::{activity, auth, mail};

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
    let link = crate::support::links::mailed(&format!("/login/magic/{raw}"));
    let data = [
        ("link", link),
        ("minutes", auth::email_change_minutes().await?.to_string()),
    ];
    if let Err(error) = mail::send("auth.email_change", &user.locale, &email, &data).await {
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
