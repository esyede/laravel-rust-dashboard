//! `GET /admin/users/export`: the filtered user list as CSV, every row (PRD M7-1).

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::db::{self, col};
use laravel::http::Download;
use laravel::prelude::*;
use laravel::stream::StreamExt;
use laravel::time::Timestamp;

use super::users::{Filters, admin_zone};
use crate::models::{Admin, User};

#[derive(db::FromRow)]
struct TeamCount {
    user_id: u64,
    teams: i64,
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(filters): Query<Filters>,
) -> laravel::Result<Download> {
    let zone = admin_zone().await?;
    let teams: HashMap<u64, i64> = db::table("team_user")
        .select(("user_id", col("id").count().alias("teams")))
        .group_by(["user_id"])
        .get::<TeamCount>()
        .await?
        .into_iter()
        .map(|row| (row.user_id, row.teams))
        .collect();
    let stamp = {
        let zone = zone.clone();
        move |at: Option<Timestamp>| {
            at.and_then(|at| at.in_tz(&zone).ok())
                .map(|at| at.format("%Y-%m-%d %H:%M"))
                .unwrap_or_default()
        }
    };

    // Times are in the display zone, named in their headers.
    let header = format!("id,name,email,status,teams,last_login_at ({zone}),created_at ({zone})\n");
    let rows = User::query()
        .filter(db::all(filters.conditions().await?))
        .order_by(User::id)
        .cursor()
        .map(move |row| {
            row.map(|user| {
                let status = if user.suspended_at.is_some() {
                    "suspended"
                } else {
                    "active"
                };
                format!(
                    "{},{},{},{},{},{},{}\n",
                    user.id,
                    csv_field(&user.name),
                    csv_field(&user.email),
                    status,
                    teams.get(&user.id).copied().unwrap_or(0),
                    stamp(user.last_login_at),
                    stamp(Some(user.created_at)),
                )
            })
        });
    let body = laravel::stream::iter([Ok(header)]).chain(rows);
    Ok(Download::try_stream("users.csv", body))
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
