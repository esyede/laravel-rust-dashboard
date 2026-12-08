//! `GET /teams/{team}/members/options?q=`: the remote member select of the
//! team activity filter.

use laravel::auth::Authenticated;
use laravel::db::{self, col};
use laravel::prelude::*;
use serde_json::json;

use crate::models::User;
use crate::services::team;

const LIMIT: u64 = 20;

#[laravel::query]
pub struct Search {
    #[validate(max_length(255))]
    q: Option<String>,
}

/// A member as a select option `[value, label]`: their name, else their
/// address.
pub fn option(member: &User) -> [String; 2] {
    let label = if member.name.is_empty() {
        &member.email
    } else {
        &member.name
    };
    [member.id.to_string(), label.clone()]
}

pub async fn index(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    Query(search): Query<Search>,
) -> laravel::Result<Response> {
    let Some((team, _)) = team::membership(&user, team_id).await? else {
        laravel::abort!(403);
    };
    let q = search.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let ids = db::table("team_user")
        .select(["user_id"])
        .filter(col("team_id").eq(team.id));
    let mut members = User::query()
        .filter(User::id.is_in(ids))
        .filter(q.map(|q| User::name.contains(q) | User::email.contains(q)))
        .order_by(User::name)
        .order_by(User::id)
        .limit(LIMIT + 1)
        .get()
        .await?;
    let more = members.len() as u64 > LIMIT;
    members.truncate(LIMIT as usize);
    let items: Vec<_> = members
        .iter()
        .map(|member| {
            let [value, label] = option(member);
            json!({ "value": value, "label": label })
        })
        .collect();
    Ok(Json(json!({ "items": items, "more": more }))
        .into_response()
        .with_header("Cache-Control", "no-store"))
}
