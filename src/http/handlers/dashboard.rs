//! `GET /dashboard`: the member's team dashboard, else team creation (PRD §6).

use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::models::User;
use crate::services::{auth, team};

#[laravel::auth::page(home)]
pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Redirect> {
    if auth::needs_onboarding(&user) {
        return Ok(Redirect::to("/onboarding"));
    }
    Ok(match team::team_and_role_of(&user).await? {
        Some((team, _)) => Redirect::to(format!("/teams/{}/dashboard", team.id)),
        None => Redirect::to("/teams/create"),
    })
}
