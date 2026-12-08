//! `POST /notifications/read-all`: marks the whole inbox read.

use laravel::auth::Authenticated;
use laravel::model::update;
use laravel::prelude::*;

use crate::models::{Notification, User};

pub async fn store(Authenticated(user): Authenticated<User>) -> laravel::Result<Redirect> {
    update!(Notification::query().filter(Notification::user_id.eq(user.id) & Notification::read_at.is_null()) {
        read_at: laravel::now(),
    })
    .await?;
    Ok(Redirect::to("/notifications"))
}
