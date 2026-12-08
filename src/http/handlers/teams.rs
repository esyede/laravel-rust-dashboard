//! Creating the member's team and its dashboard (PRD M2, D3).

use laravel::auth::Authenticated;
use laravel::cache;
use laravel::db::col;
use laravel::prelude::*;
use laravel::time::ToSpan;
use laravel::validation::ValidRequest;

use crate::models::{ActivityLog, TeamInvitation, TeamUser, User};
use crate::services::activity;
use crate::services::content;
use crate::services::entitlements;
use crate::services::invitations;
use crate::services::settings::Settings;
use crate::services::team;
use crate::support::{lang, nav, series, timezones};

/// How many members the dashboard lists (Manage shows them all).
const DASHBOARD_MEMBERS: usize = 5;

#[laravel::input]
#[validate(authenticated)]
pub struct StoreTeam {
    #[validate(required, max_length(100))]
    name: String,
}

pub async fn create(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    if team::has_team(&user).await? {
        return Ok(Redirect::to("/dashboard").into_response());
    }
    Ok(view("teams.create", data! {}).into_response())
}

pub async fn store(
    Authenticated(mut user): Authenticated<User>,
    session: Session,
    input: ValidRequest<StoreTeam>,
) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    match team::create_team(&mut user, form.name.trim()).await? {
        Ok(team) => {
            activity::log(&request, user.id, activity::Entry::team("team.create", team.id)).await;
            session.flash("flash.success", "team.created");
            Ok(Redirect::to(format!("/teams/{}/dashboard", team.id)))
        }
        Err(error) => {
            session.flash("flash.error", error.to_string());
            Ok(Redirect::to("/dashboard"))
        }
    }
}

pub async fn dashboard(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
) -> laravel::Result<Response> {
    let Some((team, role)) = team::membership(&user, team_id).await? else {
        laravel::abort!(403);
    };
    let settings = Settings::load().await?;
    let invitations_on = entitlements::team_allows(&team, "invitations").await?;
    let permissions = team::Permissions::of(&role);

    let memberships = TeamUser::query()
        .filter(TeamUser::team_id.eq(team.id))
        .order_by(TeamUser::id)
        .get()
        .await?;
    let users = User::find_many(memberships.iter().map(|m| m.user_id).collect::<Vec<_>>()).await?;
    let members: Vec<serde_json::Value> = memberships
        .iter()
        .filter_map(|membership| {
            let member = users.iter().find(|u| u.id == membership.user_id)?;
            let is_owner = member.id == team.owner_id;
            Some(serde_json::json!({
                "name": if member.name.is_empty() { &member.email } else { &member.name },
                "email": member.email,
                "initials": nav::initials(if member.name.is_empty() { &member.email } else { &member.name }),
                "role": if is_owner { team::ROLE_OWNER } else { membership.role.as_str() },
                "is_owner": is_owner,
            }))
        })
        .take(DASHBOARD_MEMBERS)
        .collect();

    let slots_used = invitations::slots_used(&team).await?;
    let invite_limit = entitlements::team_limit(&team, entitlements::LIMIT_TEAM_INVITES).await?;
    let seats_left = (invite_limit - slots_used).max(0);
    let seats_tone = match seats_left {
        0 => "danger",
        1 => "warning",
        _ => "success",
    };
    let ever_invited = TeamInvitation::query()
        .filter(TeamInvitation::team_id.eq(team.id))
        .exists()
        .await?;
    let mut checklist = Vec::new();
    if invitations_on {
        checklist.push(serde_json::json!({
            "key": "invite",
            "done": ever_invited || memberships.len() > 1,
            "label": "team.dashboard.checklist_invite",
            "href": format!("/teams/{}/settings/members", team.id),
        }));
    }
    checklist.push(serde_json::json!({
        "key": "rename",
        "done": team.updated_at > team.created_at,
        "label": "team.dashboard.checklist_rename",
        "href": format!("/teams/{}/settings/general", team.id),
    }));
    let checklist_done = checklist.iter().filter(|step| step["done"] == true).count();
    // As many activity rows as fit beside the members (and the checklist
    // while it shows), so the table stretches to the column (Go
    // `teamActivityRows`).
    let mut column = members.len() * 63;
    if checklist_done < checklist.len() {
        column += 128 + 32 * checklist.len();
    }
    let activity_rows = (column / 37).clamp(3, 12);
    let activity = ActivityLog::query()
        .filter(ActivityLog::team_id.eq(team.id))
        .order_by(ActivityLog::id.desc())
        .limit(activity_rows as u64)
        .get()
        .await?;
    let activity = activity::feed(activity).await?;
    let zone = timezones::display_zone(&user.timezone, &settings.string("app.display_timezone"));
    let (activity_series, member_series) = cache::remember(
        &format!("team.series.{}.{}.{zone}", team.id, laravel::now().in_tz(&zone)?.date()),
        60.seconds(),
        || async {
            let by_team = || Some(col("team_id").eq(team.id));
            laravel::Result::<_>::Ok((
                series::daily_counts(
                    &format!("team-activity.{}", team.id),
                    &zone,
                    "activity_logs",
                    "created_at",
                    by_team(),
                    30,
                )
                .await?,
                series::daily_counts(
                    &format!("team-members.{}", team.id),
                    &zone,
                    "team_user",
                    "created_at",
                    by_team(),
                    30,
                )
                .await?,
            ))
        },
    )
    .await?;
    let pending = invitations::pending(&team).await?.len();
    let banners = if settings.feature("banners") {
        content::banner_slides().await?
    } else {
        Vec::new()
    };
    let news = if settings.feature("news") {
        content::latest_cards(&user).await?
    } else {
        Vec::new()
    };

    Ok(view(
        "teams.dashboard",
        data! {
            team,
            role,
            permissions,
            invitations_on,
            members,
            member_total => memberships.len(),
            slots_used,
            invite_limit,
            seats_left,
            seats_tone,
            seats_percent => slots_used * 100 / invite_limit.max(1),
            checklist,
            checklist_done,
            activity_full => activity.len() >= activity_rows,
            activity,
            pending,
            activity_total => activity_series.total(),
            activity_week => activity_series.window(7, 0),
            activity_trend => activity_series.week_trend(),
            activity_spark => activity_series.sparkline(),
            activity_busiest => activity_series.busiest(),
            activity_average => format!("{:.1}", activity_series.total() as f64 / 30.0),
            activity_chart => activity_series.chart(&lang::get(&user.locale, "team.dashboard.activity_chart_title"), 240),
            member_added => member_series.total(),
            member_trend => member_series.added(),
            member_spark => member_series.sparkline(),
            activity_series,
            banners,
            news,
        },
    )
    .into_response())
}

#[laravel::input]
#[validate(authenticated)]
pub struct RenameTeam {
    #[validate(required, max_length(100))]
    name: String,
}

/// `GET /teams/{team}/settings/general`
pub async fn edit(Authenticated(user): Authenticated<User>, Params(team_id): Params<u64>) -> laravel::Result<Response> {
    let Some((team, role)) = team::membership(&user, team_id).await? else {
        laravel::abort!(403);
    };
    let permissions = team::Permissions::of(&role);
    let is_owner = role == team::ROLE_OWNER;
    Ok(view("teams.edit", data! { team, permissions, is_owner }).into_response())
}

pub async fn update(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(team_id): Params<u64>,
    input: ValidRequest<RenameTeam>,
) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let Some((mut team, role)) = team::membership(&user, team_id).await? else {
        laravel::abort!(403);
    };
    match team::rename_team(&role, &mut team, form.name.trim()).await? {
        Ok(()) => {
            activity::log(&request, user.id, activity::Entry::team("team.rename", team.id)).await;
            session.flash("flash.success", "team.renamed");
        }
        Err(error) => session.flash("flash.error", error.to_string()),
    }
    Ok(Redirect::to(format!("/teams/{team_id}/settings/general")))
}

pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(team_id): Params<u64>,
    request: Request,
) -> laravel::Result<Redirect> {
    let Some((team, _)) = team::membership(&user, team_id).await? else {
        laravel::abort!(403);
    };
    match team::delete_team(&user, team).await? {
        Ok(()) => {
            activity::log(&request, user.id, activity::Entry::team("team.delete", team_id)).await;
            session.flash("flash.success", "team.deleted");
            Ok(Redirect::to("/dashboard"))
        }
        Err(error) => {
            session.flash("flash.error", error.to_string());
            Ok(Redirect::to(format!("/teams/{team_id}/settings/general")))
        }
    }
}
