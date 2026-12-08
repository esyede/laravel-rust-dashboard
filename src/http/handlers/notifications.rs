//! The member's notification inbox (PRD M11-2).

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde::Serialize;

use crate::models::{Notification, User};

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    #[validate(one_of("read", "unread"))]
    state: Option<String>,
}

pub async fn index(
    Authenticated(user): Authenticated<User>,
    Query(filters): Query<Filters>,
) -> laravel::Result<Response> {
    let state = match filters.state.as_deref() {
        Some("unread") => Some(Notification::read_at.is_null()),
        Some("read") => Some(Notification::read_at.is_not_null()),
        _ => None,
    };
    let notifications = Notification::query()
        .filter(Notification::user_id.eq(user.id))
        .filter(state)
        .order_by(Notification::id.desc())
        .paginate(25)
        .await?
        .appends(&filters);
    let state = filters.state.clone().unwrap_or_default();
    Ok(view("notifications.index", data! { notifications, state }).into_response())
}
