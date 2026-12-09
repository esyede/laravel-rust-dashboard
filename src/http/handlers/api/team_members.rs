use laravel::prelude::*;
use serde_json::{Value, json};

use super::{PER_PAGE, api_time, token_team};
use crate::http::middleware::api_error;
use crate::models::{TeamUser, User};
use crate::services::team::Permissions;

#[laravel::query]
pub struct Page {
    page: Option<String>,
}

/// `GET /api/v1/teams/{team}/members`: members with their permissions.
pub async fn index(
    Params(team_id): Params<String>,
    Query(query): Query<Page>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(team) = token_team(&request, &team_id) else {
        return Ok(api_error(&request, 404, "not_found", None).await);
    };
    let page = query
        .page
        .and_then(|page| page.parse::<usize>().ok())
        .filter(|page| *page >= 1)
        .unwrap_or(1)
        .min(1_000_000);
    let memberships = TeamUser::query()
        .filter(TeamUser::team_id.eq(team.id))
        .order_by(TeamUser::id)
        .get()
        .await;
    let Ok(memberships) = memberships else {
        return Ok(api_error(&request, 500, "server_error", None).await);
    };
    let total = memberships.len();
    let start = ((page - 1) * PER_PAGE).min(total);
    let end = (start + PER_PAGE).min(total);
    let slice = &memberships[start..end];
    let Ok(users) = User::find_many(slice.iter().map(|m| m.user_id).collect::<Vec<_>>()).await else {
        return Ok(api_error(&request, 500, "server_error", None).await);
    };
    let members: Vec<Value> = slice
        .iter()
        .filter_map(|membership| {
            let user = users.iter().find(|u| u.id == membership.user_id)?;
            Some(json!({
                "id": user.id,
                "name": user.name,
                "email": user.email,
                "owner": user.id == team.owner_id,
                "role": membership.role,
                "permissions": Permissions::of(&membership.role),
                "joined_at": api_time(membership.created_at),
            }))
        })
        .collect();
    Ok(Json(json!({
        "data": members,
        "meta": { "page": page, "per_page": PER_PAGE, "total": total },
    }))
    .into_response())
}
