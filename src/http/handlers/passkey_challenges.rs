//! The passkey answer to a pending sign-in's challenge (`/login/2fa/passkey`):
//! the browser gets the options, then posts the signed challenge. A failure
//! counts like a wrong code. Answers are JSON for app.js.

use laravel::auth::Auth;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::json;

use crate::http::handlers::two_factor_challenges::{complete, pending_account};
use crate::http::handlers::two_factor_settings::{json_error, options_response};
use crate::models::User;
use crate::services::passkeys::{self, Ceremony};

const CEREMONY: &str = "passkey_login";

pub async fn options(request: Request) -> laravel::Result<Response> {
    let session = request.session()?;
    let Some(account) = pending_account(session).await? else {
        return json_error(&request, 401, "auth.two_factor.too_many_attempts").await;
    };
    match passkeys::begin_login(&account).await? {
        Ok((options, ceremony)) => {
            session.put(CEREMONY, serde_json::to_string(&ceremony)?);
            Ok(options_response(options))
        }
        Err(error) => json_error(&request, 422, &error.to_string()).await,
    }
}

#[laravel::input]
#[validate(anyone)]
pub struct Signed {
    #[validate(max_length(20000))]
    credential: Option<String>,
}

pub async fn store(auth_guard: Auth<User>, input: ValidRequest<Signed>) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    let session = request.session()?;
    let ceremony: Option<Ceremony> = session
        .pull::<String>(CEREMONY)
        .and_then(|state| serde_json::from_str(&state).ok());
    let credential = form.credential.unwrap_or_default();
    let location = complete(
        &auth_guard,
        &request,
        "auth.two_factor.passkey_failed",
        async |account| Ok(passkeys::finish_login(account, ceremony, &credential).await?.is_ok()),
    )
    .await?;
    Ok(Json(json!({ "redirect": location })).into_response())
}
