//! `POST /admin/settings/mail/test`: a test mail to the signed-in admin,
//! sent at once with the saved settings; the outcome shows inline.

use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::middleware::resolve_locale;
use crate::models::Admin;
use crate::services::{activity, mail};
use crate::support::lang;

pub async fn store(Authenticated(admin): Authenticated<Admin>, request: Request) -> laravel::Result<Response> {
    let locale = resolve_locale(&request).await;
    if let Err(error) = mail::send_now("mail.test", &locale, &admin.email, &[]).await {
        tracing::warn!("test mail: {error}");
        let message = lang::get_with(
            &locale,
            "admin.settings.mail_test_failed",
            &[("error", error.to_string())],
        );
        return Ok(view("components.test_result", data! { ok => false, message }).into_response());
    }
    activity::log_admin(
        &request,
        admin.id,
        activity::Entry::admin("admin.mail_tested", admin.id),
    )
    .await;
    let message = lang::get_with(
        &locale,
        "admin.settings.mail_test_sent",
        &[("email", admin.email.clone())],
    );
    Ok(view("components.test_result", data! { ok => true, message }).into_response())
}
