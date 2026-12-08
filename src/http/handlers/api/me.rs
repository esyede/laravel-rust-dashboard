use laravel::prelude::*;
use serde_json::{Value, json};

use super::{caller, data};
use crate::http::middleware::ApiCaller;

/// `GET /api/v1/me`: the token owner and the token's team.
pub async fn show(request: Request) -> Json<Value> {
    let ApiCaller { user, team, .. } = caller(&request);
    data(json!({
        "id": user.id,
        "name": user.name,
        "email": user.email,
        "locale": user.locale,
        "team": { "id": team.id, "name": team.name },
    }))
}
