//! What a team may use and how much. While billing is on, the team's plan
//! answers first; keys it leaves out fall back to the admin's
//! `limits.<key>` settings and feature switches. A feature switched off
//! globally is off for every team.

use crate::models::Team;
use crate::services::settings::{self, Settings};
use crate::services::{billing, plans};

/// Invited seats besides the owner.
pub const LIMIT_TEAM_INVITES: &str = "team_invites";

/// Active API keys at once.
pub const LIMIT_API_TOKENS: &str = "api_tokens";

/// API requests a minute across all of a team's keys.
pub const LIMIT_API_TEAM_RATE: &str = "api_team_rate_per_minute";

/// Notes a team keeps.
pub const LIMIT_NOTES: &str = "notes";

/// Tasks not done yet.
pub const LIMIT_OPEN_TASKS: &str = "open_tasks";

/// Reminders still scheduled.
pub const LIMIT_REMINDERS: &str = "reminders";

/// Capabilities a plan can grant or withhold (`app_<key>` for each application).
pub const TEAM_CAPABILITIES: [&str; 5] = ["invitations", "api", "app_notes", "app_tasks", "app_reminders"];

/// The team's plan, read once per request: the shell, the handler and
/// each entitlement check would otherwise load the subscription and plan
/// again.
async fn plan_entitlements(team: &Team) -> laravel::Result<Option<plans::Entitlements>> {
    if !Settings::load().await?.feature("billing") {
        return Ok(None);
    }
    laravel::once_for(team.id, async |id| {
        Ok(Some(plans::entitlements(billing::plan_of(id).await?.as_ref())))
    })
    .await
}

pub async fn team_limit(team: &Team, key: &str) -> laravel::Result<i64> {
    if let Some(value) = plan_entitlements(team)
        .await?
        .and_then(|plan| plan.limits.get(key).copied())
    {
        return Ok(value);
    }
    Ok(Settings::load().await?.int(&format!("limits.{key}")))
}

pub async fn team_allows(team: &Team, key: &str) -> laravel::Result<bool> {
    let settings = Settings::load().await?;
    if settings::feature_spec(key).is_some() && !settings.feature(key) {
        return Ok(false);
    }
    Ok(plan_entitlements(team)
        .await?
        .and_then(|plan| plan.allows.get(key).copied())
        .unwrap_or(true))
}
