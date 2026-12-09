//! The member's notification inbox.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::time::civil::Date;
use serde::Serialize;

use crate::models::{Notification, User};
use crate::services::settings::Settings;
use crate::support::{paging, timezones};

/// The type prefixes the inbox filters by (types are "<category>.<event>").
pub const CATEGORIES: [&str; 8] = [
    "invite",
    "member",
    "permissions",
    "team",
    "security",
    "kyc",
    "news",
    "billing",
];

/// Read as text so an unknown state, type or day is dropped, not refused.
#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    state: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    from: Option<String>,
    to: Option<String>,
    per_page: Option<u64>,
}

impl Filters {
    fn sanitized(mut self) -> Self {
        self.state = self.state.filter(|state| matches!(state.as_str(), "read" | "unread"));
        self.kind = self.kind.filter(|kind| CATEGORIES.contains(&kind.as_str()));
        self.from = self.from.filter(|day| valid_day(day).is_some());
        self.to = self.to.filter(|day| valid_day(day).is_some());
        self
    }
}

fn valid_day(text: &str) -> Option<Date> {
    text.parse::<Date>().ok().filter(|day| day.to_string() == text)
}

#[derive(Serialize)]
struct Item {
    #[serde(flatten)]
    notification: Notification,
    category: Option<&'static str>,
}

pub async fn index(
    Authenticated(user): Authenticated<User>,
    Query(filters): Query<Filters>,
) -> laravel::Result<Response> {
    let filters = filters.sanitized();
    let zone = timezones::display_zone(&user.timezone, &Settings::load().await?.string("app.display_timezone"));
    let day = |text: &Option<String>| text.as_deref().and_then(valid_day);
    let (since, until) = timezones::day_bounds(&zone, day(&filters.from), day(&filters.to))?;
    let state = match filters.state.as_deref() {
        Some("unread") => Some(Notification::read_at.is_null()),
        Some("read") => Some(Notification::read_at.is_not_null()),
        _ => None,
    };
    let per_page = paging::per_page(filters.per_page);
    let notifications = Notification::query()
        .filter(Notification::user_id.eq(user.id))
        .filter(state)
        .filter(
            filters
                .kind
                .as_ref()
                .map(|kind| Notification::kind.starts_with(format!("{kind}."))),
        )
        .filter(since.map(|at| Notification::created_at.ge(at)))
        .filter(until.map(|at| Notification::created_at.lt(at)))
        .order_by(Notification::id.desc())
        .paginate(per_page)
        .await?
        .appends(&filters);
    let pager = paging::pager(&notifications);
    let items: Vec<Item> = notifications
        .into_items()
        .into_iter()
        .map(|notification| Item {
            category: notification
                .kind
                .split_once('.')
                .and_then(|(prefix, _)| CATEGORIES.into_iter().find(|c| *c == prefix)),
            notification,
        })
        .collect();
    let active = filters.state.is_some() || filters.kind.is_some() || filters.from.is_some() || filters.to.is_some();
    Ok(view(
        "notifications.index",
        data! { items, pager, filters, active, per_page, categories => CATEGORIES },
    )
    .into_response())
}
