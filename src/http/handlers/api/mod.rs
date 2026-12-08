//! The public REST API, `/api/v1` (PRD §6, §4.7, D13). Every endpoint acts
//! for the token's team only.

pub mod me;
pub mod team_members;
pub mod teams;

use laravel::prelude::*;
use serde_json::{Value, json};

use laravel::time::Timestamp;

use crate::http::middleware::ApiCaller;
use crate::models::Team;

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

/// The token's team when `{team}` names it; any other value (a foreign id,
/// a missing one, or not a number) reads as not found (I15).
fn token_team(request: &Request, raw: &str) -> Option<Team> {
    let team = caller(request).team;
    (raw.parse::<u64>().ok() == Some(team.id)).then_some(team)
}

/// A time as the API writes it: "2006-01-02 15:04:05", UTC (Go
/// `carbon.DateTime`).
fn api_time(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M:%S").to_string()
}
