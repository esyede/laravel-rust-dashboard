use laravel::prelude::*;
use serde_json::json;

use super::{caller, data};
use crate::http::middleware::api_error;
use crate::models::TeamUser;

/// `GET /api/v1/teams/{team}`: the token's team; any other id is a 404,
/// exactly like a missing one (I15).
pub async fn show(Params(team_id): Params<u64>, request: Request) -> laravel::Result<Response> {
    let team = caller(&request).team;
    if team.id != team_id {
        return Ok(api_error(&request, 404, "not_found", None).await);
    }
    let members_count = TeamUser::query().filter(TeamUser::team_id.eq(team.id)).count().await?;
    Ok(data(json!({
        "id": team.id,
        "name": team.name,
        "owner_id": team.owner_id,
        "members_count": members_count,
        "created_at": team.created_at,
    }))
    .into_response())
}
