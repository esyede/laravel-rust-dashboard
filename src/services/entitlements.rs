//! What a team may use and how much (PRD D24, Go `entitlements.go`). The
//! answers are the admin's: `limits.<key>` settings for limits and the
//! feature switches for capabilities. A feature switched off globally is off
//! for every team.

use crate::models::Team;
use crate::services::settings::Settings;

/// Invited seats besides the owner.
pub const LIMIT_TEAM_INVITES: &str = "team_invites";

pub async fn team_limit(_team: &Team, key: &str) -> laravel::Result<i64> {
    Ok(Settings::load().await?.int(&format!("limits.{key}")))
}

pub async fn team_allows(_team: &Team, key: &str) -> laravel::Result<bool> {
    Ok(Settings::load().await?.feature(key))
}
