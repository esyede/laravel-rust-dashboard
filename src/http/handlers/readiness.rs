//! `GET /ready`: readiness, unlike `/up` (liveness), checks the database so
//! the load balancer stops sending traffic to an instance that cannot serve.

use laravel::db;
use laravel::prelude::*;
use serde_json::json;

pub async fn show() -> Response {
    match db::query!("SELECT 1").select_one().await {
        Ok(_) => Json(json!({ "status": "ok", "database": "ok" })).into_response(),
        Err(error) => {
            tracing::error!(%error, "readiness: database");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "status": "down", "database": "down" })),
            )
                .into_response()
        }
    }
}
