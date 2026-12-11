use app::models::{ActivityLog, Notification, User};
use app::services::team;
use laravel::model::create;
use laravel::testing::prelude::*;

async fn member(email: &str) -> laravel::Result<User> {
    create!(User {
        name: "Taylor",
        email: email,
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await
}

#[laravel::test]
async fn the_export_holds_only_my_data(app: Application) -> laravel::Result<()> {
    let me = member("me@example.com").await?;
    let other = member("other@example.com").await?;
    create!(Notification {
        user_id: me.id,
        kind: "member.joined",
        title: "Mine",
        body: ""
    })
    .await?;
    create!(Notification {
        user_id: other.id,
        kind: "member.joined",
        title: "Theirs",
        body: ""
    })
    .await?;

    let response = app.get("/settings/export").acting_as(&me).await;
    response
        .assert_ok()
        .assert_header("content-disposition", "attachment; filename=\"user-data.json\"");
    let bundle: serde_json::Value = serde_json::from_str(&response.text())?;
    assert_eq!(bundle["profile"]["email"], "me@example.com");
    assert_eq!(bundle["notifications"].as_array().map(Vec::len), Some(1));
    assert!(bundle["consents"]["terms_accepted_at"].is_string());
    assert!(bundle["passkeys"].is_array());
    assert_eq!(bundle["profile"]["timezone"], "UTC", "the zone it follows, by name");
    let created = bundle["profile"]["created_at"].as_str().unwrap_or_default();
    assert!(created.ends_with('Z') && created.contains('T'), "RFC 3339: {created}");
    assert!(
        bundle["notifications"][0].get("user_id").is_none(),
        "only the export's fields"
    );
    Ok(())
}

#[laravel::test]
async fn deleting_needs_the_typed_confirmation(app: Application) -> laravel::Result<()> {
    let me = member("me@example.com").await?;

    app.delete("/settings/profile")
        .acting_as(&me)
        .form([("confirm", "delete")])
        .await
        .assert_session_has("flash.error", "settings.profile.delete_confirm_error");
    app.assert_model_exists(&me).await;
    Ok(())
}

#[laravel::test]
async fn team_owners_cannot_delete_their_account(app: Application) -> laravel::Result<()> {
    let mut me = member("me@example.com").await?;
    team::create_team(&mut me, "Mine").await?.expect("team");

    app.delete("/settings/profile")
        .acting_as(&me)
        .form([("confirm", "DELETE")])
        .await
        .assert_session_has("flash.error", "settings.profile.delete_owns_teams");
    app.assert_model_exists(&me).await;
    Ok(())
}

#[laravel::test]
async fn deleting_removes_the_account_and_anonymizes_its_audit_trail(app: Application) -> laravel::Result<()> {
    let me = member("me@example.com").await?;
    let log = create!(ActivityLog {
        actor_type: "user",
        actor_id: me.id,
        action: "auth.login",
        category: "auth"
    })
    .await?;
    let detailed = create!(ActivityLog {
        actor_type: "user",
        actor_id: me.id,
        action: "user.profile_updated",
        category: "account",
        properties: Some(json!({ "field": "name" }))
    })
    .await?;

    app.delete("/settings/profile")
        .acting_as(&me)
        .form([("confirm", "DELETE")])
        .await
        .assert_redirect_to("/login")
        .assert_session_has("flash.success", "settings.profile.deleted");

    app.assert_model_missing(&me).await;
    let log = ActivityLog::find_or_fail(log.id).await?;
    assert_eq!((log.actor_type.as_str(), log.actor_id), ("system", None));
    assert_eq!(log.properties.unwrap()["anonymized"], true);
    let detailed = ActivityLog::find_or_fail(detailed.id).await?;
    assert_eq!(detailed.actor_id, None);
    assert_eq!(
        detailed.properties.unwrap(),
        json!({ "field": "name", "anonymized": true })
    );
    Ok(())
}

#[laravel::test]
async fn a_second_delete_of_the_same_account_reports_it_gone(_app: Application) -> laravel::Result<()> {
    let user = member("twice@example.com").await?;
    let stale = user.clone();

    assert!(app::services::accounts::delete(user).await?.expect("deleted"));
    assert!(!app::services::accounts::delete(stale).await?.expect("gone"));
    Ok(())
}
