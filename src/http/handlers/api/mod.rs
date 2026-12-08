//! The public REST API, `/api/v1` (PRD §6, §4.7, D13). Every endpoint acts
//! for the token's team only.

pub mod me;
pub mod team_members;
pub mod teams;

use laravel::prelude::*;
use serde_json::{Value, json};

use crate::http::middleware::ApiCaller;

/// List page size (§4.7 meta).
const PER_PAGE: usize = 20;

fn caller(request: &Request) -> ApiCaller {
    request
        .extension::<ApiCaller>()
        .cloned()
        .expect("authenticate_token runs before the API handlers")
}

fn data(payload: Value) -> Json<Value> {
    Json(json!({ "data": payload }))
}
