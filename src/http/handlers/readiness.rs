//! `GET /ready`: readiness, unlike `/up` (liveness), answers 503 while the
//! server is shutting down or the database does not answer, so the load
//! balancer stops sending traffic to an instance that cannot serve.

use laravel::db;
use laravel::prelude::*;
use serde_json::json;

pub async fn show() -> Response {
    if shutting_down() {
        return unavailable(json!({ "status": "draining" }));
    }
    let ping = laravel::task::timeout(2.seconds(), db::query!("SELECT 1").select_one()).await;
    match ping {
        Ok(Ok(_)) => Json(json!({ "status": "ok", "database": "ok" })).into_response(),
        Ok(Err(error)) => {
            tracing::error!(%error, "readiness: database");
            unavailable(json!({ "status": "down", "database": "down" }))
        }
        Err(error) => {
            tracing::error!(%error, "readiness: database");
            unavailable(json!({ "status": "down", "database": "down" }))
        }
    }
}

/// The framework refuses new background work once shutdown has begun, which
/// is the one signal of it an application can read.
fn shutting_down() -> bool {
    laravel::task::background(async { Ok(()) }).is_err()
}

fn unavailable(body: serde_json::Value) -> Response {
    (StatusCode::SERVICE_UNAVAILABLE, Json(body)).into_response()
}
