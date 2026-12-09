use app::models::{ActivityLog, Admin, AuthToken, Team, User};
use app::services::{auth, team};
use laravel::model::{create, update};
use laravel::testing::prelude::*;

async fn root() -> laravel::Result<Admin> {
    create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await
}

async fn member(name: &str, email: &str) -> laravel::Result<User> {
    create!(User {
        name: name,
        email: email,
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await
}

#[laravel::test]
async fn the_list_searches_and_filters(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    member("Taylor Otwell", "taylor@example.com").await?;
    let mut frozen = member("Frozen Fred", "fred@example.com").await?;
    update!(frozen {
        suspended_at: laravel::now()
    })
    .await?;

    app.get("/admin/users")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("taylor@example.com")
        .assert_see("fred@example.com")
        .assert_see(r#"data-total="2""#);
    app.get("/admin/users?q=TAYLOR")
        .acting_as(&admin)
        .await
        .assert_see("taylor@example.com")
        .assert_dont_see("fred@example.com");
    app.get("/admin/users?status=suspended")
        .acting_as(&admin)
        .await
        .assert_see("fred@example.com")
        .assert_dont_see("taylor@example.com");
    app.get("/admin/users?inactive=never&status=bogus")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("taylor@example.com");
    Ok(())
}

#[laravel::test]
async fn the_export_is_the_filtered_set_as_csv(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let mut owner = member("=Danger, Inc", "csv@example.com").await?;
    team::create_team(&mut owner, "Acme").await?.expect("team");
    member("Other", "other@example.com").await?;

    let response = app
        .get("/admin/users/export?q=csv&status=active")
        .acting_as(&admin)
        .await;
    response.assert_ok().assert_header("content-type", "text/csv");
    let body = response.text();
    assert!(body.starts_with("id,name,email,status,teams,last_login_at (UTC),created_at (UTC)\n"));
    assert!(body.contains(",\"'=Danger, Inc\",csv@example.com,active,1,,"));
    assert!(!body.contains("other@example.com"));

    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.users_exported", "actor_type": "admin", "actor_id": admin.id }),
    )
    .await;
    let exported = ActivityLog::first_where(ActivityLog::action.eq("admin.users_exported"))
        .await?
        .expect("logged");
    assert_eq!(
        exported.properties,
        Some(json!({ "rows": 1, "filters": { "status": "active", "search": true } }))
    );
    Ok(())
}

#[laravel::test]
async fn an_admin_edits_a_member_and_the_email_counts_as_verified(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let user = member("Old", "old@example.com").await?;
    member("Taken", "taken@example.com").await?;
    let path = format!("/admin/users/{}", user.id);

    app.get(&path)
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("old@example.com")
        .assert_see("data-user-timezone")
        .assert_see("impersonate-modal");
    app.patch(&path)
        .acting_as(&admin)
        .form([
            ("name", "New"),
            ("email", "New@Example.com"),
            ("locale", "id"),
            ("timezone", "Asia/Jakarta"),
        ])
        .await
        .assert_redirect_to(&path)
        .assert_session_has("flash.success", "admin.users.updated");
    let user = User::find_or_fail(user.id).await?;
    assert_eq!(
        (user.name.as_str(), user.email.as_str(), user.locale.as_str()),
        ("New", "new@example.com", "id")
    );
    assert_eq!(user.timezone, "", "the timezone is the member's own to set");
    assert!(user.email_verified_at.is_some());
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.user_edited", "actor_type": "admin", "actor_id": admin.id, "subject_id": user.id }),
    )
    .await;

    app.patch(&path)
        .acting_as(&admin)
        .form([("name", "New"), ("email", "taken@example.com"), ("locale", "en")])
        .await
        .assert_session_has("flash.error", "admin.users.email_taken");
    Ok(())
}

#[laravel::test]
async fn suspension_blocks_the_session_and_login_links(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let user = member("Sam", "sam@example.com").await?;
    let first = auth::request_magic_link("sam@example.com").await?;
    let signed_in = app.post(format!("/login/magic/{first}")).await;
    let raw = auth::request_magic_link("sam@example.com").await?;

    app.post(format!("/admin/users/{}/suspend", user.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.success", "admin.users.suspended");
    assert!(User::find_or_fail(user.id).await?.suspended_at.is_some());
    assert!(
        AuthToken::first_where(AuthToken::email.eq("sam@example.com") & AuthToken::used_at.is_null())
            .await?
            .is_none()
    );
    app.post(format!("/login/magic/{raw}"))
        .await
        .assert_redirect_to("/login");
    app.get("/dashboard")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/login")
        .assert_session_has("flash.error", "auth.suspended");

    app.post(format!("/admin/users/{}/unsuspend", user.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.success", "admin.users.unsuspended");
    assert!(User::find_or_fail(user.id).await?.suspended_at.is_none());
    Ok(())
}

#[laravel::test]
async fn deleting_is_refused_for_team_owners(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let mut owner = member("Owner", "owner@example.com").await?;
    team::create_team(&mut owner, "Acme").await?.expect("team");
    let loner = member("Loner", "loner@example.com").await?;

    app.delete(format!("/admin/users/{}", owner.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.error", "admin.users.delete_owns_teams");
    assert!(User::find(owner.id).await?.is_some());

    app.delete(format!("/admin/users/{}", loner.id))
        .acting_as(&admin)
        .await
        .assert_redirect_to("/admin/users")
        .assert_session_has("flash.success", "admin.users.deleted");
    assert!(User::find(loner.id).await?.is_none());
    Ok(())
}

#[laravel::test]
async fn impersonation_swaps_the_session_and_logs_writes_as_the_admin(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let mut user = member("Viewed", "viewed@example.com").await?;
    team::create_team(&mut user, "Acme").await?.expect("team");
    let team = Team::first_where(Team::owner_id.eq(user.id)).await?.expect("team");

    let started = app
        .post(format!("/admin/users/{}/impersonate", user.id))
        .with_session(json!({ "admin_id": admin.id }))
        .await;
    started
        .assert_redirect_to("/dashboard")
        .assert_session_has("impersonator_admin_id", admin.id)
        .assert_session_missing("admin_id");
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "impersonation.start", "actor_type": "admin" }),
    )
    .await;

    app.get(format!("/teams/{}/dashboard", team.id))
        .with_cookies_from(&started)
        .await
        .assert_ok()
        .assert_see("data-impersonation")
        .assert_see("Viewing as Viewed (via Root)");
    app.get("/admin/dashboard")
        .with_cookies_from(&started)
        .await
        .assert_redirect_to("/admin/login");

    let renamed = app
        .patch(format!("/teams/{}", team.id))
        .with_cookies_from(&started)
        .form([("name", "Renamed")])
        .await;
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "team.rename", "actor_type": "admin", "actor_id": admin.id }),
    )
    .await;
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "impersonation.write", "actor_type": "admin", "actor_id": admin.id }),
    )
    .await;
    app.delete("/settings/profile")
        .with_cookies_from(&renamed)
        .form([("confirm", "DELETE")])
        .await
        .assert_session_has("flash.error", "settings.profile.delete_impersonating");

    let exited = app.post("/impersonation/exit").with_cookies_from(&renamed).await;
    exited
        .assert_redirect_to("/admin/dashboard")
        .assert_session_has("admin_id", admin.id)
        .assert_session_missing("impersonator_admin_id");
    app.get("/admin/dashboard").with_cookies_from(&exited).await.assert_ok();
    app.get("/dashboard")
        .with_cookies_from(&exited)
        .await
        .assert_redirect_to("/login");
    Ok(())
}

#[laravel::test]
async fn suspended_members_cannot_be_impersonated(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let mut user = member("Gone", "gone@example.com").await?;
    update!(user {
        suspended_at: laravel::now()
    })
    .await?;

    app.post(format!("/admin/users/{}/impersonate", user.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.error", "admin.users.impersonate_suspended")
        .assert_session_missing("impersonator_admin_id");
    Ok(())
}

#[laravel::test]
async fn teams_are_listed_with_owner_and_members(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let mut owner = member("Owner Olive", "olive@example.com").await?;
    team::create_team(&mut owner, "Olive Co").await?.expect("team");
    let mut solo = member("Solo", "solo@example.com").await?;
    team::create_team(&mut solo, "Lonely").await?.expect("team");
    let olive = Team::first_where(Team::name.eq("Olive Co")).await?.expect("team");
    create!(app::models::TeamUser {
        team_id: olive.id,
        user_id: member("Guest", "guest@example.com").await?.id,
        role: "viewer"
    })
    .await?;
    create!(app::models::TeamInvitation {
        team_id: olive.id,
        email: "invitee@example.com",
        role: "viewer",
        token_hash: "h",
        invited_by: owner.id,
        expires_at: laravel::now().plus(1.days())
    })
    .await?;

    app.get("/admin/teams")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("Olive Co")
        .assert_see("Lonely")
        .assert_see(r#"<span class="label label-warning">1</span>"#);
    app.get("/admin/teams?q=olive@")
        .acting_as(&admin)
        .await
        .assert_see("Olive Co")
        .assert_dont_see("Lonely");
    app.get("/admin/teams?members=solo")
        .acting_as(&admin)
        .await
        .assert_see("Lonely")
        .assert_dont_see("Olive Co");
    app.get(format!("/admin/teams/{}", olive.id))
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("Owned by Owner Olive.")
        .assert_see("guest@example.com");
    Ok(())
}

#[laravel::test]
async fn the_list_filters_by_two_factor_and_team(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let mut secured = member("Sam Secure", "sam@example.com").await?;
    update!(secured {
        totp_confirmed_at: laravel::now()
    })
    .await?;
    let mut owner = member("Olga Owner", "olga@example.com").await?;
    let team = team::create_team(&mut owner, "Zeta Works").await?.expect("team");

    app.get("/admin/users?two_factor=on")
        .acting_as(&admin)
        .await
        .assert_see("sam@example.com")
        .assert_dont_see("olga@example.com");
    app.get("/admin/users?two_factor=off")
        .acting_as(&admin)
        .await
        .assert_see("olga@example.com")
        .assert_dont_see("sam@example.com");
    app.get(format!("/admin/users?team={}", team.id))
        .acting_as(&admin)
        .await
        .assert_see("olga@example.com")
        .assert_dont_see("sam@example.com")
        .assert_see(&format!(r#"<option value="{}" selected>Zeta Works</option>"#, team.id));
    Ok(())
}

#[laravel::test]
async fn team_options_search_by_name(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let mut owner = member("Olga Owner", "olga@example.com").await?;
    team::create_team(&mut owner, "Zeta Works").await?.expect("team");
    let mut other = member("Al", "al@example.com").await?;
    team::create_team(&mut other, "Alpha Labs").await?.expect("team");

    let response = app.get("/admin/teams/options?q=zeta").acting_as(&admin).await;
    response.assert_ok().assert_header("cache-control", "no-store");
    let body: serde_json::Value = serde_json::from_str(&response.text()).expect("json");
    assert_eq!(body["more"], false);
    assert_eq!(body["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["items"][0]["label"], "Zeta Works");

    app.get("/admin/teams/options").await.assert_redirect_to("/admin/login");
    Ok(())
}

#[laravel::test]
async fn an_admin_sign_in_ends_an_impersonation(app: Application) -> laravel::Result<()> {
    // A link alone signs this admin in, so the sign-in completes at once.
    app::services::settings::update(&[("security.require_admin_2fa".into(), "false".into())])
        .await?
        .ok();
    let admin = create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en"
    })
    .await?;
    let user = member("Viewed", "viewed@example.com").await?;
    let started = app
        .post(format!("/admin/users/{}/impersonate", user.id))
        .with_session(json!({ "admin_id": admin.id }))
        .await;
    let (_, link) = app::services::admin_auth::request_magic_link("root@example.com")
        .await?
        .expect("link");

    let signed_in = app
        .post(format!("/admin/login/magic/{link}"))
        .with_cookies_from(&started)
        .await;
    signed_in
        .assert_redirect_to("/admin/dashboard")
        .assert_session_has("admin_id", admin.id)
        .assert_session_missing("impersonator_admin_id");
    app.get("/dashboard")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/login");
    Ok(())
}

#[laravel::test]
async fn gateway_settings_open_while_billing_is_off(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    app.get("/admin/features/billing/gateways/tripay")
        .acting_as(&admin)
        .await
        .assert_ok();
    Ok(())
}
