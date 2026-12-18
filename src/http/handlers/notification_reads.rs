//! `POST /notifications/{notification}/read`: marks one read and follows its
//! deep link when it is a local path.

use laravel::auth::Authenticated;
use laravel::model::update;
use laravel::prelude::*;

use crate::models::{Notification, User};

pub async fn store(Authenticated(user): Authenticated<User>, Params(id): Params<u64>) -> laravel::Result<Redirect> {
    let Some(mut notification) =
        Notification::first_where(Notification::id.eq(id) & Notification::user_id.eq(user.id)).await?
    else {
        laravel::abort!(404);
    };
    if notification.read_at.is_none() {
        update!(notification {
            read_at: laravel::now()
        })
        .await?;
    }
    let target = notification
        .data
        .as_ref()
        .and_then(|data| data.get("url"))
        .and_then(|url| url.as_str())
        // Browsers read `/\host` like `//host`: either would leave the site.
        .filter(|url| url.starts_with('/') && !url.starts_with("//") && !url.contains('\\'))
        .unwrap_or("/notifications");
    Ok(Redirect::to(target.to_string()))
}
