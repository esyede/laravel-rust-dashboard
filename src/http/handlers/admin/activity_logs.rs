//! `GET /admin/activity-logs`: the whole audit trail.

use laravel::auth::Authenticated;
use laravel::db::{self, Condition, col};
use laravel::pagination::Paginator;
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::time::civil::Date;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::users::{admin_zone, team_option};
use crate::models::{ActivityLog, Admin, Team, User};
use crate::services::activity::Actors;
use crate::support::{paging, shared};

/// A text search without dates is bounded to this many days (it scans names
/// and properties); the window shows in the date filter.
const SEARCH_WINDOW_DAYS: i64 = 30;

#[laravel::query]
#[derive(Clone, Serialize)]
pub struct Filters {
    #[validate(max_length(100))]
    action: Option<String>,
    #[serde(rename = "actorType")]
    #[validate(one_of(["user", "admin", "system"]))]
    actor_type: Option<String>,
    #[validate(max_length(40))]
    category: Option<String>,
    #[validate(max_length(255))]
    q: Option<String>,
    from: Option<Date>,
    to: Option<Date>,
    team: Option<u64>,
    user: Option<u64>,
    per_page: Option<u64>,
}

impl Filters {
    fn query(&self) -> Option<&str> {
        self.q.as_deref().map(str::trim).filter(|q| !q.is_empty())
    }

    fn active(&self) -> bool {
        self.action.is_some()
            || self.actor_type.is_some()
            || self.category.is_some()
            || self.query().is_some()
            || self.from.is_some()
            || self.to.is_some()
            || self.team.is_some()
            || self.user.is_some()
    }

    /// The list's URL with one filter changed (and the page reset); a new
    /// category drops the action.
    fn with(&self, key: &str, value: Option<String>) -> String {
        let mut next = self.clone();
        match key {
            "actorType" => next.actor_type = value,
            "category" => {
                next.category = value;
                next.action = None;
            }
            "team" => next.team = value.and_then(|v| v.parse().ok()),
            "user" => next.user = value.and_then(|v| v.parse().ok()),
            _ => {}
        }
        let mut pairs: Vec<(&str, String)> = Vec::new();
        let mut set = |key, value: Option<String>| {
            if let Some(value) = value.filter(|v| !v.is_empty()) {
                pairs.push((key, value));
            }
        };
        set("action", next.action.clone());
        set("actorType", next.actor_type.clone());
        set("category", next.category.clone());
        set("q", next.query().map(str::to_string));
        set("from", next.from.map(|d| d.to_string()));
        set("to", next.to.map(|d| d.to_string()));
        set("team", next.team.map(|id| id.to_string()));
        set("user", next.user.map(|id| id.to_string()));
        set(
            "per_page",
            Some(paging::per_page(next.per_page))
                .filter(|n| *n != paging::DEFAULT)
                .map(|n| n.to_string()),
        );
        if pairs.is_empty() {
            return "/admin/activity-logs".into();
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish();
        format!("/admin/activity-logs?{query}")
    }

    /// Every filter as conditions; the facets leave out their own.
    async fn conditions(&self, actor: bool, category: bool) -> laravel::Result<Vec<Condition>> {
        let zone = admin_zone().await?;
        let day_start = |day: Date| day.in_tz(&zone).map(Timestamp::from);
        let mut out = Vec::new();
        if let Some(q) = self.query() {
            let people = |table| {
                db::table(table)
                    .select(["id"])
                    .filter(col("name").contains(q) | col("email").contains(q))
            };
            let teams = db::table("teams").select(["id"]).filter(col("name").contains(q));
            out.push(
                ActivityLog::action.contains(q)
                    | (ActivityLog::actor_type.eq("user") & ActivityLog::actor_id.is_in(people("users")))
                    | (ActivityLog::actor_type.eq("admin") & ActivityLog::actor_id.is_in(people("admins")))
                    | ActivityLog::team_id.is_in(teams)
                    | db::expr(crate::support::sql::json_text("properties")?).contains(q),
            );
        }
        if let Some(from) = self.from {
            out.push(ActivityLog::created_at.ge(day_start(from)?));
        }
        if let Some(to) = self.to {
            out.push(ActivityLog::created_at.lt(day_start(to.tomorrow()?)?));
        }
        if category {
            if let Some(action) = &self.action {
                out.push(ActivityLog::action.eq(action.clone()));
            }
            if let Some(name) = &self.category {
                out.push(ActivityLog::category.eq(name.clone()));
            }
        }
        if actor && let Some(kind) = &self.actor_type {
            out.push(ActivityLog::actor_type.eq(kind.clone()));
        }
        if let Some(team) = self.team {
            out.push(ActivityLog::team_id.eq(team));
        }
        if let Some(user) = self.user {
            out.push(ActivityLog::actor_type.eq("user") & ActivityLog::actor_id.eq(user));
        }
        Ok(out)
    }

    fn cache_key(&self, kind: &str) -> String {
        let digest = Sha256::digest(serde_json::to_vec(self).unwrap_or_default());
        format!("admin.activity.{kind}.{}", hex::encode(&digest[..12]))
    }
}

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    log: ActivityLog,
    actor_name: String,
    team_name: Option<String>,
    properties_pretty: Option<String>,
}

/// Counts per actor type and per category, each with every other filter
/// applied, so a number matches what a click shows.
#[derive(Default, Deserialize, Serialize)]
struct Facets {
    actors: Vec<(String, i64)>,
    categories: Vec<(String, i64)>,
}

async fn count_facets(filters: &Filters) -> laravel::Result<Facets> {
    let actors: Vec<(String, i64)> = db::table("activity_logs")
        .select(("actor_type", col("*").count().alias("n")))
        .filter(db::all(filters.conditions(false, true).await?))
        .group_by(["actor_type"])
        .get()
        .await?;
    let mut categories: Vec<(String, i64)> = db::table("activity_logs")
        .select(("category", col("*").count().alias("n")))
        .filter(db::all(filters.conditions(true, false).await?))
        .group_by(["category"])
        .get()
        .await?;
    categories.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(Facets { actors, categories })
}

/// The distinct actions for the filter select. New names only come with new
/// code, so the full scan is cached for a few minutes.
async fn actions() -> laravel::Result<Vec<String>> {
    shared::remember("admin.activity.actions", 300, || async {
        db::table("activity_logs")
            .select(["action"])
            .distinct()
            .order_by("action")
            .pluck::<String>("action")
            .await
    })
    .await
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(mut filters): Query<Filters>,
) -> laravel::Result<Response> {
    if filters.category.as_ref().is_some_and(|c| {
        c.is_empty()
            || !c
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    }) {
        filters.category = None;
    }
    if let (Some(from), Some(to)) = (filters.from, filters.to)
        && from > to
    {
        (filters.from, filters.to) = (Some(to), Some(from));
    }
    if filters.query().is_some() && filters.from.is_none() && filters.to.is_none() {
        let today = laravel::now().in_tz(&admin_zone().await?)?.date();
        filters.from = Some(today.checked_sub((SEARCH_WINDOW_DAYS - 1).days())?);
    }

    let facets = match shared::remember(&filters.cache_key("facets"), 30, || count_facets(&filters)).await {
        Ok(facets) => facets,
        Err(_) => count_facets(&filters).await?,
    };
    // The facets hold the total too, so the trail is not counted once more.
    let total: i64 = facets
        .actors
        .iter()
        .filter(|(kind, _)| filters.actor_type.as_ref().is_none_or(|picked| picked == kind))
        .map(|(_, count)| count)
        .sum();
    let per_page = paging::per_page(filters.per_page);
    let page = laravel::pagination::current_page();
    // A range of days walks the index on the time, not the whole trail.
    let by_time = filters.from.is_some() || filters.to.is_some();
    let mut query = ActivityLog::query().filter(db::all(filters.conditions(true, true).await?));
    if by_time {
        query = query.order_by(ActivityLog::created_at.desc());
    }
    // The ids alone come from the index: a deep page reads no row it skips.
    let ids = query
        .order_by(ActivityLog::id.desc())
        .limit(per_page)
        .offset((page - 1).saturating_mul(per_page))
        .pluck(ActivityLog::id)
        .await?;
    let mut entries = ActivityLog::find_many(ids).await?;
    entries.sort_by_key(|log| std::cmp::Reverse((by_time.then_some(log.created_at), log.id)));
    let entries = Paginator::new(entries, total as u64, per_page, page).appends(&filters);
    let pager = paging::pager(&entries);
    let actors = Actors::of(entries.items()).await?;
    let teams = Team::find_many(entries.items().iter().filter_map(|row| row.team_id).collect::<Vec<_>>()).await?;
    let entries: Vec<Row> = entries
        .into_items()
        .into_iter()
        .map(|log| Row {
            actor_name: actors.name(&log),
            team_name: log
                .team_id
                .and_then(|id| teams.iter().find(|t| t.id == id).map(|t| t.name.clone())),
            properties_pretty: log
                .properties
                .as_ref()
                .filter(|value| !value.is_null())
                .and_then(|value| serde_json::to_string_pretty(value).ok()),
            log,
        })
        .collect();

    let actor_counts: Vec<_> = ["user", "admin", "system"]
        .into_iter()
        .map(|kind| {
            let count = facets.actors.iter().find(|(k, _)| k == kind).map_or(0, |(_, n)| *n);
            json!({ "kind": kind, "count": count, "url": filters.with("actorType", Some(kind.into())), "active": filters.actor_type.as_deref() == Some(kind) })
        })
        .collect();
    let category_counts: Vec<_> = facets
        .categories
        .iter()
        .map(|(name, count)| {
            json!({ "name": name, "count": count, "url": filters.with("category", Some(name.clone())), "active": filters.category.as_deref() == Some(name) })
        })
        .collect();
    let user_name = match filters.user {
        Some(id) => User::find(id)
            .await?
            .map(|u| if u.name.is_empty() { u.email } else { u.name }),
        None => None,
    };
    let rows_links: Vec<_> = entries
        .iter()
        .map(|row| {
            json!({
                "user": row.log.actor_id.map(|id| filters.with("user", Some(id.to_string()))),
                "team": row.log.team_id.map(|id| filters.with("team", Some(id.to_string()))),
            })
        })
        .collect();

    Ok(view(
        "admin.activity_logs.index",
        data! {
            entries,
            rows_links,
            pager,
            filters,
            active => filters.active(),
            per_page,
            actions => actions().await?,
            team_options => team_option(filters.team).await?,
            actor_counts,
            actor_total => facets.actors.iter().map(|(_, n)| n).sum::<i64>(),
            actor_all_url => filters.with("actorType", None),
            category_counts,
            category_total => facets.categories.iter().map(|(_, n)| n).sum::<i64>(),
            category_all_url => filters.with("category", None),
            user_name,
            user_clear_url => filters.with("user", None),
        },
    )
    .into_response())
}
