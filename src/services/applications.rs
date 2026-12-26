//! Applications: modules the admin offers and each team switches on for
//! itself. An app works for a team while the admin offers it
//! (`apps.<key>`), the team's plan allows it (`app_<key>`) and the team
//! switched it on (a `team_apps` row). Switching it off keeps its data.

use laravel::model::{FoundOrCreated, create};

use crate::models::{Team, TeamApp, User};
use crate::services::entitlements;
use crate::services::settings::{Field, Settings, int};
use crate::services::team;
use crate::support::sql::write_once;

/// One application in the registry.
#[derive(Debug)]
pub struct App {
    pub key: &'static str,
    /// The setting row of the admin's switch (`apps.<key>`).
    pub switch: &'static str,
    pub icon: &'static str,
    /// The lang key of its name.
    pub name: &'static str,
    /// The plan limit its rows count against (`limits.<limit>` without a plan).
    pub limit: &'static str,
    pub settings: &'static [Field],
}

impl App {
    /// The capability a plan grants or withholds.
    pub fn capability(&self) -> String {
        capability(self.key)
    }

    /// The app's page in a team.
    pub fn url(&self, team_id: u64) -> String {
        format!("/teams/{team_id}/{}", self.key)
    }
}

pub const NOTES: &str = "notes";
pub const TASKS: &str = "tasks";
pub const REMINDERS: &str = "reminders";

/// The registry, in display order.
pub const APPS: &[App] = &[
    App {
        key: NOTES,
        switch: "apps.notes",
        name: "apps.notes.name",
        icon: "sticky-note",
        limit: entitlements::LIMIT_NOTES,
        settings: &[int("limits.notes", "app:notes", "200", 1, 100_000)],
    },
    App {
        key: TASKS,
        switch: "apps.tasks",
        name: "apps.tasks.name",
        icon: "check-square",
        limit: entitlements::LIMIT_OPEN_TASKS,
        settings: &[int("limits.open_tasks", "app:tasks", "500", 1, 100_000)],
    },
    App {
        key: REMINDERS,
        switch: "apps.reminders",
        name: "apps.reminders.name",
        icon: "bell",
        limit: entitlements::LIMIT_REMINDERS,
        settings: &[int("limits.reminders", "app:reminders", "10", 1, 10_000)],
    },
];

pub fn spec(key: &str) -> Option<&'static App> {
    APPS.iter().find(|app| app.key == key)
}

/// The registry entry whose admin switch is `key`.
pub fn by_switch(key: &str) -> Option<&'static App> {
    APPS.iter().find(|app| app.switch == key)
}

pub fn capability(key: &str) -> String {
    format!("app_{key}")
}

/// Whether the admin offers the app.
pub fn offered(settings: &Settings, app: &App) -> bool {
    settings.bool(app.switch)
}

/// The apps the team may switch on: offered and allowed by its plan.
pub async fn available(team: &Team) -> laravel::Result<Vec<&'static App>> {
    let settings = Settings::load().await?;
    let mut apps = Vec::new();
    for app in APPS {
        if offered(&settings, app) && entitlements::team_allows(team, &app.capability()).await? {
            apps.push(app);
        }
    }
    Ok(apps)
}

/// The apps working for the team now, in registry order.
pub async fn enabled(team: &Team) -> laravel::Result<Vec<&'static App>> {
    let switched_on = switched_on(team).await?;
    Ok(available(team)
        .await?
        .into_iter()
        .filter(|app| switched_on.iter().any(|key| key == app.key))
        .collect())
}

pub async fn is_enabled(team: &Team, key: &str) -> laravel::Result<bool> {
    Ok(enabled(team).await?.iter().any(|app| app.key == key))
}

/// The keys of the team's `team_apps` rows, whatever the admin and plan say.
pub async fn switched_on(team: &Team) -> laravel::Result<Vec<String>> {
    laravel::once_for(team.id, async |team_id| {
        TeamApp::query()
            .filter(TeamApp::team_id.eq(team_id))
            .pluck(TeamApp::app)
            .await
    })
    .await
}

/// Switches the app on for the team; false when it already was.
pub async fn enable(team: &Team, user: &User, app: &App) -> laravel::Result<bool> {
    let row = TeamApp::first_or_create(
        TeamApp::team_id.eq(team.id) & TeamApp::app.eq(app.key),
        create!(TeamApp {
            enabled_by: user.id,
            ..
        }),
    )
    .found_or_created()
    .await?;
    Ok(matches!(row, FoundOrCreated::Created(_)))
}

/// Switches the app off for the team; false when it already was.
pub async fn disable(team: &Team, app: &App) -> laravel::Result<bool> {
    let removed = write_once(
        TeamApp::query()
            .filter(TeamApp::team_id.eq(team.id) & TeamApp::app.eq(app.key))
            .delete(),
    )
    .await?;
    Ok(removed > 0)
}

/// How many teams switched each app on, for the admin page.
pub async fn teams_using(key: &str) -> laravel::Result<u64> {
    TeamApp::query().filter(TeamApp::app.eq(key)).count().await
}

/// The team behind `/teams/{team}/<app>` with the member's role: 403 for
/// strangers, 404 while the app does not work for the team.
pub async fn workspace(user: &User, team_id: u64, key: &str) -> laravel::Result<(Team, String)> {
    let Some((team, role)) = team::membership(user, team_id).await? else {
        laravel::abort!(403);
    };
    if !is_enabled(&team, key).await? {
        laravel::abort!(404);
    }
    Ok((team, role))
}

/// The team's cap on the app's rows.
pub async fn limit(team: &Team, app: &App) -> laravel::Result<i64> {
    entitlements::team_limit(team, app.limit).await
}

/// Locks the team's row for the rest of the transaction, so two creates
/// cannot both take the last slot under a limit.
pub async fn lock_team(team_id: u64) -> laravel::Result<()> {
    laravel::db::table("teams")
        .filter(laravel::db::col("id").eq(team_id))
        .lock_for_update()
        .value::<u64>("id")
        .await?;
    Ok(())
}

/// A create refused because the team is at its plan's limit.
#[derive(Debug, PartialEq, thiserror::Error)]
#[error("apps.limit_reached")]
pub struct LimitReached(pub i64);
