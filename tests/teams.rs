use app::models::{Team, TeamUser, User};
use app::services::team;
use laravel::model::create;
use laravel::testing::prelude::*;

async fn onboarded(email: &str) -> laravel::Result<User> {
    create!(User {
        name: "Taylor",
        email: email,
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await
}

#[laravel::test]
async fn members_without_a_team_are_asked_to_create_one(app: Application) -> laravel::Result<()> {
    let user = onboarded("solo@example.com").await?;

    app.get("/dashboard")
        .acting_as(&user)
        .await
        .assert_redirect_to("/teams/create");
    app.get("/teams/create")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_see("Create a team");
    Ok(())
}

#[laravel::test]
async fn creating_a_team_makes_the_member_its_owner(app: Application) -> laravel::Result<()> {
    let user = onboarded("owner@example.com").await?;

    let response = app.post("/teams").acting_as(&user).form([("name", "Acme")]).await;
    let team = Team::first_where(Team::owner_id.eq(user.id))
        .await?
        .expect("team created");
    response
        .assert_redirect_to(format!("/teams/{}/dashboard", team.id))
        .assert_session_has("flash.success", "team.created");

    app.assert_database_has(
        "team_user",
        json!({ "team_id": team.id, "user_id": user.id, "role": "owner" }),
    )
    .await;
    assert_eq!(User::find_or_fail(user.id).await?.current_team_id, Some(team.id));

    app.get("/dashboard")
        .acting_as(&user)
        .await
        .assert_redirect_to(format!("/teams/{}/dashboard", team.id));
    app.get(format!("/teams/{}/dashboard", team.id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_see("Acme")
        .assert_see(&format!("/teams/{}/settings/members", team.id));
    Ok(())
}

#[laravel::test]
async fn members_start_teams_up_to_the_admin_limit_and_switch_between_them(app: Application) -> laravel::Result<()> {
    let mut user = onboarded("busy@example.com").await?;
    let first = team::create_team(&mut user, "First").await?.expect("first team");

    app.get("/teams/create")
        .acting_as(&user)
        .await
        .assert_redirect_to("/dashboard")
        .assert_session_has("flash.error", "team.limit_reached");
    app.post("/teams")
        .acting_as(&user)
        .form([("name", "Second")])
        .await
        .assert_session_has("flash.error", "team.limit_reached");
    app.assert_database_count("teams", 1).await;

    app::services::settings::update(&[("limits.teams_per_user".into(), "2".into())])
        .await?
        .expect("saved");
    let page = app.get(format!("/teams/{}/dashboard", first.id)).acting_as(&user).await;
    page.assert_ok()
        .assert_see("data-team-menu")
        .assert_see("data-create-team");
    let created = app.post("/teams").acting_as(&user).form([("name", "Second")]).await;
    let second = Team::first_where(Team::name.eq("Second")).await?.expect("second team");
    created.assert_redirect_to(format!("/teams/{}/dashboard", second.id));

    let user = User::find(user.id).await?.expect("user");
    assert_eq!(user.current_team_id, Some(second.id));
    app.get("/dashboard")
        .acting_as(&user)
        .await
        .assert_redirect_to(format!("/teams/{}/dashboard", second.id));
    app.get(format!("/teams/{}/dashboard", first.id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_see("First")
        .assert_see("Second")
        .assert_dont_see("data-create-team");
    let user = User::find(user.id).await?.expect("user");
    app.get("/dashboard")
        .acting_as(&user)
        .await
        .assert_redirect_to(format!("/teams/{}/dashboard", first.id));
    app.post("/teams")
        .acting_as(&user)
        .form([("name", "Third")])
        .await
        .assert_session_has("flash.error", "team.limit_reached");
    app.assert_database_count("teams", 2).await;
    Ok(())
}

#[laravel::test]
async fn strangers_cannot_open_a_teams_dashboard(app: Application) -> laravel::Result<()> {
    let mut owner = onboarded("a@example.com").await?;
    let team = team::create_team(&mut owner, "Private").await?.expect("team");
    let stranger = onboarded("b@example.com").await?;

    app.get(format!("/teams/{}/dashboard", team.id))
        .acting_as(&stranger)
        .await
        .assert_status(403);
    Ok(())
}

#[laravel::test]
async fn a_team_needs_a_name(app: Application) -> laravel::Result<()> {
    let user = onboarded("blank@example.com").await?;

    app.post("/teams")
        .acting_as(&user)
        .from("/teams/create")
        .form([("name", "")])
        .await
        .assert_redirect_back_with_errors(&["name"]);
    Ok(())
}

async fn team_with(owner_email: &str, members: &[(&str, &str)]) -> laravel::Result<(Team, User, Vec<User>)> {
    let mut owner = onboarded(owner_email).await?;
    let team = team::create_team(&mut owner, "Acme").await?.expect("team");
    let mut added = Vec::new();
    for (email, role) in members {
        let member = onboarded(email).await?;
        create!(app::models::TeamUser {
            team_id: team.id,
            user_id: member.id,
            role: *role
        })
        .await?;
        added.push(member);
    }
    Ok((team, owner, added))
}

#[laravel::test]
async fn the_owner_renames_and_viewers_cannot(app: Application) -> laravel::Result<()> {
    let (team, owner, members) = team_with("o@example.com", &[("v@example.com", "viewer")]).await?;
    let url = format!("/teams/{}", team.id);

    app.patch(&url)
        .acting_as(&owner)
        .form([("name", "Renamed")])
        .await
        .assert_session_has("flash.success", "team.renamed");
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "team.rename", "actor_id": owner.id, "team_id": team.id }),
    )
    .await;
    app.patch(&url)
        .acting_as(&members[0])
        .form([("name", "Hijack")])
        .await
        .assert_session_has("flash.error", "team.forbidden");

    assert_eq!(Team::find_or_fail(team.id).await?.name, "Renamed");
    app.get(format!("{url}/settings/general"))
        .acting_as(&members[0])
        .await
        .assert_ok()
        .assert_dont_see("data-delete-team");
    Ok(())
}

#[laravel::test]
async fn only_the_owner_deletes_the_team(app: Application) -> laravel::Result<()> {
    let (team, owner, members) = team_with("o@example.com", &[("a@example.com", "admin")]).await?;
    let url = format!("/teams/{}", team.id);

    app.delete(&url)
        .acting_as(&members[0])
        .await
        .assert_session_has("flash.error", "team.forbidden");
    app.delete(&url)
        .acting_as(&owner)
        .await
        .assert_redirect_to("/dashboard");

    app.assert_database_missing("teams", json!({ "id": team.id })).await;
    app.assert_database_count("team_user", 0).await;
    app.assert_database_has(
        "notifications",
        json!({ "user_id": members[0].id, "type": "team.deleted" }),
    )
    .await;
    assert_eq!(User::find_or_fail(owner.id).await?.current_team_id, None);
    Ok(())
}

#[laravel::test]
async fn the_owner_changes_roles_but_admins_cannot(app: Application) -> laravel::Result<()> {
    let (team, owner, members) = team_with(
        "o@example.com",
        &[("a@example.com", "admin"), ("e@example.com", "editor")],
    )
    .await?;
    let editor = format!("/teams/{}/members/{}", team.id, members[1].id);

    app.patch(&editor)
        .acting_as(&members[0])
        .form([("role", "admin")])
        .await
        .assert_session_has("flash.error", "team.forbidden");
    app.patch(&editor)
        .acting_as(&owner)
        .form([("role", "viewer")])
        .await
        .assert_session_has("flash.success", "team.permissions_updated");
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "member.permissions_changed", "actor_id": owner.id, "team_id": team.id }),
    )
    .await;
    app.patch(format!("/teams/{}/members/{}", team.id, owner.id))
        .acting_as(&owner)
        .form([("role", "viewer")])
        .await
        .assert_session_has("flash.error", "team.owner_protected");

    app.assert_database_has("team_user", json!({ "user_id": members[1].id, "role": "viewer" }))
        .await;
    app.assert_database_has(
        "notifications",
        json!({ "user_id": members[1].id, "type": "permissions.changed" }),
    )
    .await;
    Ok(())
}

#[laravel::test]
async fn admins_remove_editors_but_not_other_admins_or_the_owner(app: Application) -> laravel::Result<()> {
    let (team, owner, members) = team_with(
        "o@example.com",
        &[
            ("a@example.com", "admin"),
            ("a2@example.com", "admin"),
            ("e@example.com", "editor"),
        ],
    )
    .await?;
    let remove = |user: &User| format!("/teams/{}/members/{}", team.id, user.id);

    app.delete(remove(&owner))
        .acting_as(&members[0])
        .await
        .assert_session_has("flash.error", "team.owner_protected");
    app.delete(remove(&members[1]))
        .acting_as(&members[0])
        .await
        .assert_session_has("flash.error", "team.forbidden");
    app.delete(remove(&members[2]))
        .acting_as(&members[0])
        .await
        .assert_session_has("flash.success", "team.member_removed");

    app.assert_database_missing("team_user", json!({ "user_id": members[2].id }))
        .await;
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "member.remove", "subject_id": members[2].id }),
    )
    .await;
    Ok(())
}

#[laravel::test]
async fn members_can_leave_but_the_owner_cannot(app: Application) -> laravel::Result<()> {
    let (team, owner, members) = team_with("o@example.com", &[("v@example.com", "viewer")]).await?;

    app.delete(format!("/teams/{}/members/{}", team.id, members[0].id))
        .acting_as(&members[0])
        .await
        .assert_redirect_to("/dashboard")
        .assert_session_has("flash.success", "team.member_removed");
    app.delete(format!("/teams/{}/members/{}", team.id, owner.id))
        .acting_as(&owner)
        .await
        .assert_session_has("flash.error", "team.owner_protected");

    app.assert_database_missing("team_user", json!({ "user_id": members[0].id }))
        .await;
    app.assert_database_has("notifications", json!({ "user_id": owner.id, "type": "member.left" }))
        .await;
    Ok(())
}

#[laravel::test]
async fn the_members_page_lists_everyone_with_their_role(app: Application) -> laravel::Result<()> {
    let (team, owner, added) = team_with("o@example.com", &[("v@example.com", "viewer")]).await?;

    app.get(format!("/teams/{}/settings/members", team.id))
        .acting_as(&owner)
        .await
        .assert_ok()
        .assert_see("o@example.com")
        .assert_see("v@example.com")
        .assert_see("Owner")
        .assert_see("Never");
    let members = |role: &str| {
        let path = format!("/teams/{}/settings/members?role={role}", team.id);
        let app = &app;
        let owner = &owner;
        async move { app.get(path).acting_as(owner).await }
    };
    members("viewer")
        .await
        .assert_see(r#"data-total="1""#)
        .assert_see(&format!(r#"data-member="{}""#, added[0].id))
        .assert_dont_see(&format!(r#"data-member="{}""#, owner.id));
    members("owner")
        .await
        .assert_see(&format!(r#"data-member="{}""#, owner.id))
        .assert_see(r#"data-total="1""#);
    members("admin").await.assert_see(r#"data-total="0""#);
    Ok(())
}

#[laravel::test]
async fn refusals_render_the_translated_error_page(app: Application) -> laravel::Result<()> {
    let mut owner = onboarded("a@example.com").await?;
    let team = team::create_team(&mut owner, "Private").await?.expect("team");
    let stranger = create!(User {
        name: "B",
        email: "b@example.com",
        locale: "id",
        terms_accepted_at: laravel::now()
    })
    .await?;

    app.get(format!("/teams/{}/dashboard", team.id))
        .acting_as(&stranger)
        .await
        .assert_status(403)
        .assert_see("data-error=\"403\"")
        .assert_see("Akses ditolak");
    app.get("/no-such-page")
        .await
        .assert_status(404)
        .assert_see("data-error=\"404\"");
    Ok(())
}

#[laravel::test]
async fn the_dashboard_shows_seats_and_the_new_team_checklist(app: Application) -> laravel::Result<()> {
    let (team, owner, _) = team_with("o@example.com", &[("v@example.com", "viewer")]).await?;

    app.get(format!("/teams/{}/dashboard", team.id))
        .acting_as(&owner)
        .await
        .assert_ok()
        .assert_see("1 / 5")
        .assert_see("data-step=\"invite\" data-done=\"true\"")
        .assert_see("data-step=\"rename\" data-done=\"false\"")
        .assert_see("v@example.com");
    Ok(())
}

#[laravel::test]
async fn creating_a_team_shows_up_in_its_activity_feed(app: Application) -> laravel::Result<()> {
    let user = create!(User {
        name: "Feed",
        email: "feed@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;

    app.post("/teams").acting_as(&user).form([("name", "Feedy")]).await;
    let team = app::models::Team::first_where(app::models::Team::name.eq("Feedy"))
        .await?
        .expect("team");
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "team.create", "actor_id": user.id, "team_id": team.id, "category": "team" }),
    )
    .await;
    app.get(format!("/teams/{}/dashboard", team.id))
        .acting_as(&user)
        .await
        .assert_see("data-activity")
        .assert_see("Feed")
        .assert_see("created the team");
    Ok(())
}

async fn logged(team: &Team, actor: &User, action: &str, at: &str) -> laravel::Result<()> {
    create!(app::models::ActivityLog {
        actor_type: "user",
        actor_id: actor.id,
        team_id: team.id,
        action: action,
        category: app::models::ActivityLog::category_of(action),
        subject_type: "team",
        subject_id: team.id,
        created_at: at.parse::<laravel::time::Timestamp>().expect("timestamp")
    })
    .await?;
    Ok(())
}

#[laravel::test]
async fn members_read_the_full_activity_log_with_filters(app: Application) -> laravel::Result<()> {
    let (team, owner, members) = team_with("log-owner@example.com", &[("log-viewer@example.com", "viewer")]).await?;
    let viewer = &members[0];
    logged(&team, &owner, "team.rename", "2026-03-01T10:00:00Z").await?;
    logged(&team, &owner, "invite.create", "2026-03-05T10:00:00Z").await?;
    logged(&team, viewer, "member.left", "2026-03-09T10:00:00Z").await?;
    let path = format!("/teams/{}/activity", team.id);

    app.get(&path)
        .acting_as(viewer)
        .await
        .assert_ok()
        .assert_see("renamed the team")
        .assert_see("sent an invitation")
        .assert_see("left the team")
        .assert_see("Invitations");

    let options = app
        .get(format!("/teams/{}/members/options?q=log-viewer", team.id))
        .acting_as(viewer)
        .await;
    options.assert_ok();
    let body: serde_json::Value = serde_json::from_str(&options.text()).expect("json");
    assert_eq!(body["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["items"][0]["value"], viewer.id.to_string());
    app.get(format!("{path}?member={}", viewer.id))
        .acting_as(viewer)
        .await
        .assert_see(&format!(r#"<option value="{}" selected>"#, viewer.id))
        .assert_see("left the team")
        .assert_dont_see("renamed the team");

    app.get(format!("{path}?category=invite"))
        .acting_as(viewer)
        .await
        .assert_see("sent an invitation")
        .assert_dont_see("renamed the team");

    app.get(format!("{path}?member={}", viewer.id))
        .acting_as(viewer)
        .await
        .assert_see("left the team")
        .assert_dont_see("sent an invitation");

    app.get(format!("{path}?from=2026-03-08&to=2026-03-02"))
        .acting_as(viewer)
        .await
        .assert_see("sent an invitation")
        .assert_dont_see("renamed the team")
        .assert_dont_see("left the team");

    app.get(format!("{path}?category=bogus&from=nope"))
        .acting_as(viewer)
        .await
        .assert_ok()
        .assert_see("renamed the team");
    Ok(())
}

#[laravel::test]
async fn strangers_cannot_read_a_teams_activity(app: Application) -> laravel::Result<()> {
    let (team, _, _) = team_with("log-private@example.com", &[]).await?;
    let stranger = onboarded("log-stranger@example.com").await?;

    app.get(format!("/teams/{}/activity", team.id))
        .acting_as(&stranger)
        .await
        .assert_forbidden();
    Ok(())
}

async fn notices(user: &User, kind: &str) -> laravel::Result<u64> {
    app::models::Notification::query()
        .filter(app::models::Notification::user_id.eq(user.id) & app::models::Notification::kind.eq(kind))
        .count()
        .await
}

#[laravel::test]
async fn repeated_team_changes_notify_once(_app: Application) -> laravel::Result<()> {
    let (team, owner, members) = team_with(
        "o@example.com",
        &[("e@example.com", "editor"), ("v@example.com", "viewer")],
    )
    .await?;

    team::set_role(&owner, &team, &members[0], "viewer")
        .await?
        .expect("changed");
    team::set_role(&owner, &team, &members[0], "viewer")
        .await?
        .expect("same role");
    assert_eq!(notices(&members[0], "permissions.changed").await?, 1);

    team::leave_team(&members[1], &team).await?.expect("left");
    team::leave_team(&members[1], &team).await?.expect("left already");
    assert_eq!(notices(&owner, "member.left").await?, 1);
    Ok(())
}

#[laravel::test]
async fn a_resubmitted_team_create_makes_one_team(_app: Application) -> laravel::Result<()> {
    let mut owner = onboarded("o@example.com").await?;
    let first = team::create_team(&mut owner, "Acme").await?.expect("team");
    let again = team::create_team(&mut owner, "Acme").await?.expect("same team");

    assert_eq!(first.id, again.id);
    Ok(())
}

#[laravel::test]
async fn the_dashboard_lists_five_members_and_counts_them_all(app: Application) -> laravel::Result<()> {
    let mut owner = onboarded("m0@example.com").await?;
    let team = team::create_team(&mut owner, "Acme").await?.expect("team");
    for n in 1..7 {
        let member = onboarded(&format!("m{n}@example.com")).await?;
        create!(TeamUser {
            team_id: team.id,
            user_id: member.id,
            role: "viewer"
        })
        .await?;
    }
    app.get(format!("/teams/{}/dashboard", team.id))
        .acting_as(&owner)
        .await
        .assert_see(r#"data-members="7""#)
        .assert_see("m4@example.com")
        .assert_dont_see("m5@example.com");
    Ok(())
}
