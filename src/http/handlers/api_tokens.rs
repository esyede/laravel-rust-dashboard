//! `/teams/{team}/settings/api`: the team's API tokens. Only the owner
//! and members with manage_settings see them.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::time::civil::Date;
use laravel::validation::{InvalidInput, ValidRequest};
use laravel::view::View;
use serde::Serialize;

use crate::models::{ApiToken, Team, User};
use crate::services::settings::Settings;
use crate::services::team::{self, Permissions};
use crate::services::{activity, api_tokens, entitlements};
use crate::support::{lang, paging};

const RAW_TOKEN: &str = "api_token";

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    status: Option<String>,
    per_page: Option<u64>,
}

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    token: ApiToken,
    expired: bool,
}

/// The member's team when it may use the API (403 otherwise), and whether
/// the member may manage its tokens.
async fn api_team(user: &User, team_id: u64) -> laravel::Result<(Team, bool)> {
    let Some((team, role)) = team::membership(user, team_id).await? else {
        laravel::abort!(403);
    };
    if !entitlements::team_allows(&team, "api").await? {
        laravel::abort!(403);
    }
    Ok((team, Permissions::of(&role).manage_settings))
}

async fn zone(user: &User) -> laravel::Result<String> {
    Ok(Settings::load().await?.member_zone(&user.timezone))
}

pub async fn documentation(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
) -> laravel::Result<View> {
    let (team, manages) = api_team(&user, team_id).await?;
    if !manages {
        laravel::abort!(403);
    }
    Ok(view(
        "teams.api_docs",
        data! { team, endpoint => laravel::url::to("/api/v1") },
    ))
}

pub async fn index(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    Query(mut filters): Query<Filters>,
    session: Session,
) -> laravel::Result<Response> {
    let (team, manages) = api_team(&user, team_id).await?;
    if !manages {
        laravel::abort!(403);
    }
    filters.status = filters
        .status
        .filter(|status| matches!(status.as_str(), "active" | "expired" | "revoked"));
    let now = laravel::now().timestamp();
    let status = match filters.status.as_deref() {
        Some("revoked") => Some(ApiToken::revoked_at.is_not_null()),
        Some("expired") => {
            Some(ApiToken::revoked_at.is_null() & ApiToken::expires_at.is_not_null() & ApiToken::expires_at.le(now))
        }
        Some("active") => {
            Some(ApiToken::revoked_at.is_null() & (ApiToken::expires_at.is_null() | ApiToken::expires_at.gt(now)))
        }
        _ => None,
    };
    let total = ApiToken::query().filter(ApiToken::team_id.eq(team.id)).count().await?;
    let tokens = ApiToken::query()
        .filter(ApiToken::team_id.eq(team.id))
        .filter(status)
        .order_by(ApiToken::id.desc())
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&tokens);
    let rows: Vec<Row> = tokens
        .items()
        .iter()
        .cloned()
        .map(|token| Row {
            expired: token.revoked_at.is_none() && token.expires_at.is_some_and(|at| at < now),
            token,
        })
        .collect();
    let active = api_tokens::active_count(&team).await?;
    let limit = entitlements::team_limit(&team, entitlements::LIMIT_API_TOKENS).await?;
    let tz = zone(&user).await?;
    let tomorrow = now.in_tz(&tz)?.date().tomorrow()?.to_string();
    Ok(view(
        "teams.api",
        data! {
            team,
            rows,
            pager,
            total,
            active,
            limit,
            status => filters.status.clone().unwrap_or_default(),
            per_page => paging::per_page(filters.per_page),
            raw_token => session.get::<String>(RAW_TOKEN),
            tz,
            tomorrow,
        },
    )
    .into_response())
}

#[laravel::input]
#[validate(authenticated)]
pub struct NewToken {
    #[validate(required, max_length(100))]
    name: String,
    #[validate(max_length(32))]
    expires_at: Option<String>,
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params(team_id): Params<u64>,
    input: ValidRequest<NewToken>,
) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let (team, manages) = api_team(&user, team_id).await?;
    let page = format!("/teams/{}/settings/api", team.id);
    let session = request.session()?;
    let zone = zone(&user).await?;
    let invalid = |key: &str| -> laravel::Error {
        let mut errors = InvalidInput::new();
        errors.add("expires_at", key.to_string());
        errors.into()
    };
    let expires_at = match form.expires_at.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        None => None,
        Some(value) => {
            // A day in the display timezone (its start).
            let start = value.parse::<Date>().ok().and_then(|day| day.in_tz(&zone).ok());
            let Some(start) = start else {
                return Err(invalid("team.settings.api.expires_invalid"));
            };
            let start = laravel::time::Timestamp::from(start);
            if start <= laravel::now().timestamp() {
                return Err(invalid("team.settings.api.expires_past"));
            }
            Some(start)
        }
    };
    if !manages {
        session.flash("flash.error", "team.forbidden");
        return Ok(Redirect::to(page));
    }
    match api_tokens::create(&user, &team, form.name.trim(), expires_at).await? {
        Ok((raw, token)) => {
            let entry = activity::Entry {
                action: "api_token.created",
                subject_type: "api_token",
                subject_id: token.id,
                team_id: Some(team.id),
                properties: Some(serde_json::json!({ "name": token.name })),
            };
            activity::log(&request, user.id, entry).await;
            session.flash(RAW_TOKEN, raw);
            session.flash("flash.success", "team.api.created");
        }
        Err(api_tokens::Error::LimitReached(limit)) => {
            let message = lang::get_with(
                &user.locale,
                "team.settings.api.limit_reached",
                &[("n", limit.to_string())],
            );
            session.flash("flash.error", message);
        }
        Err(error) => {
            return Err(invalid(&error.to_string()));
        }
    }
    Ok(Redirect::to(page))
}

pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params((team_id, token_id)): Params<(u64, u64)>,
    request: Request,
) -> laravel::Result<Response> {
    let (team, manages) = api_team(&user, team_id).await?;
    let session = request.session()?;
    let page = format!("/teams/{}/settings/api", team.id);
    let Some(token) = ApiToken::first_where(ApiToken::team_id.eq(team.id) & ApiToken::id.eq(token_id)).await? else {
        session.flash("flash.error", "team.api.not_found");
        return Ok(crate::support::htmx::location(&request, &page));
    };
    if !manages {
        session.flash("flash.error", "team.forbidden");
        return Ok(crate::support::htmx::location(&request, &page));
    }
    api_tokens::revoke(&token).await?;
    let entry = activity::Entry {
        action: "api_token.revoked",
        subject_type: "api_token",
        subject_id: token.id,
        team_id: Some(team.id),
        properties: Some(serde_json::json!({ "name": token.name })),
    };
    activity::log(&request, user.id, entry).await;
    session.flash("flash.success", "team.api.revoked");
    Ok(crate::support::htmx::location(&request, &page))
}
