//! `GET /admin/users/export`: the filtered user list as CSV, every row.

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::db::{self, Condition, col};
use laravel::http::Download;
use laravel::prelude::*;
use laravel::stream::Stream;
use laravel::time::Timestamp;

use super::users::{Filters, admin_zone};
use crate::models::{Admin, User};
use crate::services::activity;

const BATCH: u64 = 1000;

#[derive(db::FromRow)]
struct TeamCount {
    user_id: u64,
    teams: i64,
}

pub async fn index(
    Authenticated(admin): Authenticated<Admin>,
    Query(filters): Query<Filters>,
    request: Request,
) -> laravel::Result<Download> {
    let zone = admin_zone().await?;
    let conditions = filters.conditions().await?;
    let count = User::query().filter(db::all(conditions.clone())).count().await?;
    let entry = activity::Entry::panel("admin.users_exported")
        .with(serde_json::json!({ "rows": count, "filters": logged_filters(&filters)? }));
    activity::log_admin(&request, admin.id, entry).await;
    Ok(Download::try_stream("users.csv", rows(conditions, zone)))
}

/// Walked by id a batch at a time, each with its own team counts: the
/// whole table is never held in memory.
fn rows(conditions: Vec<Condition>, zone: String) -> impl Stream<Item = laravel::Result<String>> + Send + 'static {
    // Times are in the display zone, named in their headers.
    let header = format!("id,name,email,status,teams,last_login_at ({zone}),created_at ({zone})\n");
    let stamp = move |at: Option<Timestamp>| {
        at.and_then(|at| at.in_tz(&zone).ok())
            .map(|at| at.format("%Y-%m-%d %H:%M"))
            .unwrap_or_default()
    };
    laravel::stream::try_stream! {
        yield header;
        let mut last_id = 0;
        loop {
            let users = User::query()
                .filter(db::all(conditions.clone()) & User::id.gt(last_id))
                .order_by(User::id)
                .limit(BATCH)
                .get()
                .await?;
            let teams = team_counts(users.iter().map(|user| user.id).collect()).await?;
            let mut chunk = String::new();
            for user in &users {
                let status = if user.suspended_at.is_some() { "suspended" } else { "active" };
                chunk.push_str(&format!(
                    "{},{},{},{},{},{},{}\n",
                    user.id,
                    csv_field(&user.name),
                    csv_field(&user.email),
                    status,
                    teams.get(&user.id).copied().unwrap_or(0),
                    stamp(user.last_login_at),
                    stamp(Some(user.created_at)),
                ));
            }
            yield chunk;
            match users.last() {
                Some(user) if users.len() as u64 == BATCH => last_id = user.id,
                _ => break,
            }
        }
    }
}

/// The filters as set, the search text left out: it may be a name or an
/// address.
fn logged_filters(filters: &Filters) -> laravel::Result<serde_json::Value> {
    let mut logged = serde_json::Map::new();
    if let serde_json::Value::Object(set) = serde_json::to_value(filters)? {
        logged.extend(
            set.into_iter()
                .filter(|(key, value)| !value.is_null() && !matches!(key.as_str(), "q" | "per_page")),
        );
    }
    if filters.q.as_deref().is_some_and(|q| !q.trim().is_empty()) {
        logged.insert("search".into(), true.into());
    }
    Ok(logged.into())
}

async fn team_counts(users: Vec<u64>) -> laravel::Result<HashMap<u64, i64>> {
    if users.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(db::table("team_user")
        .select(("user_id", col("id").count().alias("teams")))
        .filter(col("user_id").is_in(users))
        .group_by(["user_id"])
        .get::<TeamCount>()
        .await?
        .into_iter()
        .map(|row| (row.user_id, row.teams))
        .collect())
}

/// Quotes a field when it needs it and defuses spreadsheet formulas.
fn csv_field(value: &str) -> String {
    let value = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{value}")
    } else {
        value.to_string()
    };
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::csv_field;

    #[test]
    fn quotes_and_defuses_fields() {
        assert_eq!(csv_field("Taylor"), "Taylor");
        assert_eq!(csv_field("Otwell, Taylor"), "\"Otwell, Taylor\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("=SUM(A1)"), "'=SUM(A1)");
    }
}
