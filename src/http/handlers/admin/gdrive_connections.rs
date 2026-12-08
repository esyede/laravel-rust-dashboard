//! `/admin/settings/gdrive/*`: connecting Google Drive in three steps.
//! `create` opens Google's consent screen in a new tab (the state and PKCE
//! verifier wait in the session); `store` takes the address Google landed
//! on, pasted back; `destroy` forgets the account and its folder.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::json;

use super::feature_settings::{Backup, render_backup};
use crate::models::Admin;
use crate::services::activity;
use crate::services::gdrive::{self, ConnectError};
use crate::services::settings::Settings;
use crate::support::htmx;

const STATE: &str = "gdrive_state";
const VERIFIER: &str = "gdrive_verifier";

pub async fn create(Authenticated(_admin): Authenticated<Admin>, session: Session) -> laravel::Result<Response> {
    let (client_id, _) = gdrive::oauth_client(&Settings::load().await?);
    if client_id.is_empty() {
        session.flash("flash.error", ConnectError::NoClient.key());
        return Ok(Redirect::to("/admin/features").status(303).into_response());
    }
    let (verifier, challenge) = gdrive::pkce();
    let state = gdrive::state();
    session.put(STATE, state.clone());
    session.put(VERIFIER, verifier);
    Ok(Redirect::to(gdrive::auth_url(&client_id, &state, &challenge)).into_response())
}

#[laravel::input]
#[validate(authenticated)]
pub struct Pasted {
    gdrive_url: Option<String>,
}

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<Pasted>,
) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    let pasted = form.gdrive_url.unwrap_or_default();
    let session = request.session()?;
    let outcome = async {
        let (code, state) = gdrive::parse_redirect(&pasted)?;
        let expected = session.get::<String>(STATE).unwrap_or_default();
        let verifier = session.get::<String>(VERIFIER).unwrap_or_default();
        if expected.is_empty() || state != expected {
            return Err(ConnectError::State);
        }
        session.forget(STATE);
        session.forget(VERIFIER);
        Ok((code, verifier))
    }
    .await;
    let connected = match outcome {
        Ok((code, verifier)) => gdrive::connect(&code, &verifier).await?.map(|_| ()),
        Err(error) => Err(error),
    };
    if let Err(error) = connected {
        let backup = Backup {
            at: Some((2, "gdrive")),
            gdrive_url: pasted,
            gdrive_error: Some(error.key()),
            ..Backup::default()
        };
        return render_backup(&request, 422, &Settings::load().await?, None, None, backup).await;
    }
    log(
        &request,
        &admin,
        &[
            "gdrive.refresh_token",
            "gdrive.folder_id",
            "backup.disk",
            "features.backup",
        ],
    )
    .await;
    session.flash("flash.success", "ui.features.gdrive_done");
    Ok(htmx::location(&request, "/admin/features"))
}

pub async fn destroy(Authenticated(admin): Authenticated<Admin>, request: Request) -> laravel::Result<Response> {
    match gdrive::disconnect().await {
        Ok(()) => {
            log(&request, &admin, &["gdrive.refresh_token", "gdrive.folder_id"]).await;
            request
                .session()?
                .flash("flash.success", "ui.features.gdrive_disconnected");
        }
        Err(error) => {
            tracing::error!("{error}");
            request.session()?.flash("flash.error", "app.errors.server");
        }
    }
    Ok(htmx::location(&request, "/admin/features"))
}

async fn log(request: &Request, admin: &Admin, keys: &[&str]) {
    let entry = activity::Entry::admin("admin.feature_settings_changed", admin.id)
        .with(json!({ "feature": "backup", "keys": keys }));
    activity::log_admin(request, admin.id, entry).await;
}
