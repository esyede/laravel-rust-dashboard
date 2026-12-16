use app::models::{ApiToken, Team, TeamUser, User};
use app::services::{api_tokens, settings, team};
use laravel::model::create;
use laravel::testing::prelude::*;

async fn onboarded(email: &str) -> laravel::Result<User> {
    create!(User {
        name: "Member",
        email: email,
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await
}

async fn team_with_editor() -> laravel::Result<(Team, User, User)> {
    let mut owner = onboarded("owner@example.com").await?;
    let team = team::create_team(&mut owner, "Acme").await?.expect("team");
    let editor = onboarded("editor@example.com").await?;
    create!(TeamUser {
        team_id: team.id,
        user_id: editor.id,
        role: "editor"
    })
    .await?;
    Ok((team, owner, editor))
}

#[laravel::test]
async fn an_owner_mints_a_token_shown_once(app: Application) -> laravel::Result<()> {
    let (team, owner, editor) = team_with_editor().await?;
    let page = format!("/teams/{}/settings/api", team.id);

    app.get(&page).acting_as(&editor).await.assert_forbidden();
    app.get(&page)
        .acting_as(&owner)
        .await
        .assert_ok()
        .assert_see(r#"id="token-modal""#)
        .assert_see(&format!("{page}/docs"));
    app.get(format!("{page}/docs"))
        .acting_as(&editor)
        .await
        .assert_forbidden();
    app.get(format!("{page}/docs"))
        .acting_as(&owner)
        .await
        .assert_ok()
        .assert_see("Bearer $API_TOKEN")
        .assert_see(&format!("/api/v1/teams/{}/members?page=1", team.id));

    let created = app.post(&page).acting_as(&owner).form([("name", "CI")]).await;
    created
        .assert_redirect_to(&page)
        .assert_session_has("flash.success", "team.api.created");
    let token = ApiToken::first_where(ApiToken::team_id.eq(team.id)).await?.unwrap();
    assert!(
        token.expires_at.is_some(),
        "api.max_token_days caps a token without an expiry"
    );
    app.assert_database_has("activity_logs", json!({ "action": "api_token.created" }))
        .await;
    app.assert_database_has(
        "notifications",
        json!({ "user_id": owner.id, "type": "security.api_token_created" }),
    )
    .await;

    app.post(&page)
        .acting_as(&owner)
        .form([("name", "Old"), ("expires_at", "2001-01-01")])
        .await
        .assert_invalid(&["expires_at"]);

    app.delete(format!("{page}/{}", token.id))
        .acting_as(&owner)
        .await
        .assert_session_has("flash.success", "team.api.revoked");
    assert!(ApiToken::find(token.id).await?.unwrap().revoked_at.is_some());
    Ok(())
}

#[laravel::test]
async fn the_api_answers_for_the_tokens_team_only(app: Application) -> laravel::Result<()> {
    let (team, owner, _) = team_with_editor().await?;
    let (raw, _) = api_tokens::create(&owner, &team, "CI", None).await?.unwrap();
    let bearer = format!("Bearer {raw}");

    app.get("/api/v1/me")
        .await
        .assert_status(401)
        .assert_json_path("error.code", "unauthorized");
    app.get("/api/v1/me")
        .header("Authorization", &bearer)
        .await
        .assert_ok()
        .assert_json_path("data.email", "owner@example.com")
        .assert_json_path("data.team.id", team.id);
    app.get(format!("/api/v1/teams/{}", team.id))
        .header("Authorization", &bearer)
        .await
        .assert_ok()
        .assert_header("X-RateLimit-Limit", "60")
        .assert_json_path("data.members_count", 2);
    app.get(format!("/api/v1/teams/{}/members", team.id))
        .header("Authorization", &bearer)
        .await
        .assert_ok()
        .assert_json_path("meta.total", 2)
        .assert_json_path("data.1.role", "editor")
        .assert_json_path("data.1.permissions.manage_settings", false);
    app.get(format!("/api/v1/teams/{}", team.id + 1))
        .header("Authorization", &bearer)
        .await
        .assert_status(404)
        .assert_json_path("error.code", "not_found");
    app.get("/api/v1/teams/abc")
        .header("Authorization", &bearer)
        .await
        .assert_status(404)
        .assert_json_path("error.code", "not_found");
    let created = app
        .get(format!("/api/v1/teams/{}", team.id))
        .header("Authorization", &bearer)
        .await
        .json()["data"]["created_at"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(created.len(), "2026-11-08 09:00:00".len(), "{created}");
    assert_eq!(&created[10..11], " ");
    Ok(())
}

#[laravel::test]
async fn switching_the_api_off_closes_every_endpoint(app: Application) -> laravel::Result<()> {
    let (team, owner, _) = team_with_editor().await?;
    let (raw, _) = api_tokens::create(&owner, &team, "CI", None).await?.unwrap();
    settings::update(&[("features.api".into(), "false".into())]).await?.ok();

    app.get("/api/v1/me")
        .header("Authorization", format!("Bearer {raw}"))
        .await
        .assert_not_found()
        .assert_json_path("error.code", "not_found");
    app.get(format!("/teams/{}/settings/api", team.id))
        .acting_as(&owner)
        .await
        .assert_not_found();
    Ok(())
}

#[laravel::test]
async fn a_member_without_manage_settings_is_told_and_sent_back(app: Application) -> laravel::Result<()> {
    let (team, owner, editor) = team_with_editor().await?;
    let page = format!("/teams/{}/settings/api", team.id);
    let (_, token) = api_tokens::create(&owner, &team, "CI", None).await?.unwrap();

    app.post(&page)
        .acting_as(&editor)
        .form([("name", "Mine")])
        .await
        .assert_redirect_to(&page)
        .assert_session_has("flash.error", "team.forbidden");
    app.delete(format!("{page}/{}", token.id))
        .acting_as(&editor)
        .await
        .assert_session_has("flash.error", "team.forbidden");
    assert_eq!(
        ApiToken::query().filter(ApiToken::team_id.eq(team.id)).count().await?,
        1
    );
    assert!(ApiToken::find(token.id).await?.unwrap().revoked_at.is_none());
    Ok(())
}

#[laravel::test]
async fn callers_without_a_bearer_token_do_not_share_one_bucket(app: Application) -> laravel::Result<()> {
    team_with_editor().await?;
    for _ in 0..60 {
        app.get("/api/v1/me")
            .header("Authorization", "Basic one")
            .await
            .assert_status(401);
    }
    app.get("/api/v1/me")
        .header("Authorization", "Basic one")
        .await
        .assert_status(429);
    app.get("/api/v1/me")
        .header("Authorization", "Basic two")
        .await
        .assert_status(401);
    Ok(())
}

#[laravel::test]
async fn the_api_rate_follows_its_setting(app: Application) -> laravel::Result<()> {
    team_with_editor().await?;
    settings::update(&[("api.rate_per_minute".into(), "2".into())])
        .await?
        .ok();
    for _ in 0..2 {
        app.get("/api/v1/me")
            .header("Authorization", "Basic one")
            .await
            .assert_status(401)
            .assert_header("X-RateLimit-Limit", "2");
    }
    app.get("/api/v1/me")
        .header("Authorization", "Basic one")
        .await
        .assert_status(429);
    Ok(())
}

#[laravel::test]
async fn a_team_holds_up_to_its_limit_of_working_tokens(app: Application) -> laravel::Result<()> {
    let (team, owner, _) = team_with_editor().await?;
    let page = format!("/teams/{}/settings/api", team.id);
    settings::update(&[("limits.api_tokens".into(), "2".into())])
        .await?
        .expect("saved");
    let (_, first) = api_tokens::create(&owner, &team, "One", None).await?.unwrap();
    api_tokens::create(&owner, &team, "Two", None).await?.unwrap();

    app.get(&page)
        .acting_as(&owner)
        .await
        .assert_ok()
        .assert_see("2 of 2 active keys");
    app.post(&page)
        .acting_as(&owner)
        .form([("name", "Three")])
        .await
        .assert_redirect_to(&page)
        .assert_session_has(
            "flash.error",
            "This team already has 2 active API keys, the most it may hold. Revoke one first.",
        );
    app.assert_database_count("api_tokens", 2).await;

    api_tokens::revoke(&first).await?;
    app.post(&page)
        .acting_as(&owner)
        .form([("name", "Three")])
        .await
        .assert_session_has("flash.success", "team.api.created");

    settings::update(&[("features.billing".into(), "true".into())])
        .await?
        .expect("saved");
    create!(app::models::Plan {
        code: "free",
        name: "Free",
        is_active: true,
        is_default: true,
        entitlements: Some(r#"{"limits":{"api_tokens":3}}"#.to_string())
    })
    .await?;
    app.post(&page)
        .acting_as(&owner)
        .form([("name", "Four")])
        .await
        .assert_session_has("flash.success", "team.api.created");
    assert!(matches!(
        api_tokens::create(&owner, &team, "Five", None).await?,
        Err(api_tokens::Error::LimitReached(3))
    ));
    Ok(())
}

#[laravel::test]
async fn a_teams_keys_share_one_rate_besides_their_own(app: Application) -> laravel::Result<()> {
    let (team, owner, _) = team_with_editor().await?;
    settings::update(&[("limits.api_team_rate_per_minute".into(), "3".into())])
        .await?
        .expect("saved");
    let (first, _) = api_tokens::create(&owner, &team, "One", None).await?.unwrap();
    let (second, _) = api_tokens::create(&owner, &team, "Two", None).await?.unwrap();

    for raw in [&first, &second, &first] {
        app.get("/api/v1/me")
            .header("Authorization", format!("Bearer {raw}"))
            .await
            .assert_ok();
    }
    app.get("/api/v1/me")
        .header("Authorization", format!("Bearer {second}"))
        .await
        .assert_status(429)
        .assert_header("X-RateLimit-Limit", "3");
    Ok(())
}
