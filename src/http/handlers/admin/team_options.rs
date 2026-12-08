//! `GET /admin/teams/options?q=`: the remote team select of the panel's
//! filters, so a page never renders every team.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::models::{Admin, Team};

const LIMIT: u64 = 20;

#[laravel::query]
pub struct Search {
    #[validate(max_length(255))]
    q: Option<String>,
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(search): Query<Search>,
) -> laravel::Result<Response> {
    let q = search.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let mut teams = Team::query()
        .filter(q.map(|q| Team::name.contains(q)))
        .order_by(Team::name)
        .order_by(Team::id)
        .limit(LIMIT + 1)
        .get()
        .await?;
    let more = teams.len() as u64 > LIMIT;
    teams.truncate(LIMIT as usize);
    let items: Vec<_> = teams
        .into_iter()
        .map(|team| json!({ "value": team.id.to_string(), "label": team.name }))
        .collect();
    Ok(Json(json!({ "items": items, "more": more }))
        .into_response()
        .with_header("Cache-Control", "no-store"))
}
