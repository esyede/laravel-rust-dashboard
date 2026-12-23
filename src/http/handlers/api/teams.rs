use laravel::prelude::*;
use serde_json::json;

use super::{api_time, data, token_team};
use crate::http::middleware::api_error;
use crate::models::TeamUser;

/// `GET /api/v1/teams/{team}`: the token's team; any other id is a 404,
/// exactly like a missing one.
pub async fn show(Params(team_id): Params<String>, request: Request) -> laravel::Result<Response> {
    let Some(team) = token_team(&request, &team_id) else {
        return Ok(api_error(&request, 404, "not_found", None).await);
    };
    let Ok(members_count) = TeamUser::query().filter(TeamUser::team_id.eq(team.id)).count().await else {
        return Ok(api_error(&request, 500, "server_error", None).await);
    };
    Ok(data(json!({
        "id": team.id,
        "name": team.name,
        "owner_id": team.owner_id,
        "members_count": members_count,
        "created_at": api_time(team.created_at),
    }))
    .into_response())
}
