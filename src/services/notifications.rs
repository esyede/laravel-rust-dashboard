//! In-app notifications. Title and body are translated into the
//! recipient's locale when stored.

use laravel::model::create;

use crate::models::{Notification, User};
use crate::services::settings::Settings;
use crate::support::lang;
use crate::support::sql::write_once;

/// Stores `notification.{kind}.title|body`; failures are logged, never raised.
pub async fn notify(user: &User, kind: &str, replace: &[(&str, String)], data: Option<serde_json::Value>) {
    if let Err(error) = try_notify(user, kind, replace, data).await {
        tracing::error!(%error, kind, "notification failed");
    }
}

pub(super) async fn try_notify(
    user: &User,
    kind: &str,
    replace: &[(&str, String)],
    data: Option<serde_json::Value>,
) -> laravel::Result<()> {
    if !Settings::load().await?.feature("notifications") {
        return Ok(());
    }
    let title = lang::get_with(&user.locale, &format!("notification.{kind}.title"), replace);
    let body = lang::get_with(&user.locale, &format!("notification.{kind}.body"), replace);
    write_once(create!(Notification {
        user_id: user.id,
        kind: kind,
        title: title,
        body: body,
        data: data
    }))
    .await?;
    Ok(())
}
