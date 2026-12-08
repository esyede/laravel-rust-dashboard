//! First-login onboarding: name, locale and terms consent (D2, M1-6, M13-1).

use laravel::auth::Authenticated;
use laravel::model::update;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use laravel::view::View;

use crate::http::handlers::invitation_links::LOGIN_INTENT;
use crate::models::User;
use crate::services::activity;
use crate::services::{auth, team};
use crate::support::lang;

#[laravel::input]
#[validate(authenticated)]
pub struct CompleteOnboarding {
    #[validate(required, max_length(255))]
    name: String,
    #[serde(default)]
    locale: String,
    #[serde(default)]
    #[validate(accepted)]
    terms: bool,
}

pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    if !auth::needs_onboarding(&user) {
        return Ok(Redirect::to("/dashboard").into_response());
    }
    let page: View = view("auth.onboarding", data! { user_locale => &user.locale });
    Ok(page.into_response())
}

pub async fn store(
    Authenticated(mut user): Authenticated<User>,
    session: Session,
    input: ValidRequest<CompleteOnboarding>,
) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let locale = lang::normalize(&form.locale);
    update!(user {
        name: form.name.trim(),
        locale: locale,
        terms_accepted_at: laravel::now()
    })
    .await?;
    session.put("locale", locale);
    activity::log(
        &request,
        user.id,
        activity::Entry::user("user.onboarding_completed", user.id),
    )
    .await;
    // The head user gets their team right away (D2); invitees join by link.
    if let Some(team) = team::auto_create(&mut user).await? {
        activity::log(&request, user.id, activity::Entry::team("team.create", team.id)).await;
        session.flash("flash.success", "team.created");
    }
    Ok(Redirect::to(
        session
            .pull::<String>(LOGIN_INTENT)
            .unwrap_or_else(|| "/dashboard".into()),
    ))
}
