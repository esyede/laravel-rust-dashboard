use app::models::{ActivityLog, Admin, Team, User};
use app::services::{log_files, team};
use laravel::model::create;
use laravel::testing::prelude::*;

async fn root() -> laravel::Result<Admin> {
    create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en"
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

async fn logged(
    actor_type: &str,
    actor_id: Option<u64>,
    action: &str,
    team_id: Option<u64>,
    at: &str,
) -> laravel::Result<()> {
    create!(ActivityLog {
        actor_type: actor_type,
        actor_id: actor_id,
        team_id: team_id,
        action: action,
        category: ActivityLog::category_of(action),
        properties: json!({ "note": "<script>alert(1)</script>" }),
        ip: "10.0.0.1",
        created_at: at.parse::<laravel::time::Timestamp>().expect("timestamp")
    })
    .await?;
    Ok(())
}

#[laravel::test]
async fn the_activity_log_filters_compose(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let mut owner = member("Olivia", "olivia@example.com").await?;
    team::create_team(&mut owner, "Acme").await?.expect("team");
    let acme = Team::first_where(Team::name.eq("Acme")).await?.expect("team");
    logged(
        "user",
        Some(owner.id),
        "team.rename",
        Some(acme.id),
        "2026-03-01T10:00:00Z",
    )
    .await?;
    logged(
        "admin",
        Some(admin.id),
        "admin.user_suspended",
        None,
        "2026-03-05T10:00:00Z",
    )
    .await?;
    logged(
        "system",
        None,
        "auth.login_mail_cap_reached",
        None,
        "2026-03-09T10:00:00Z",
    )
    .await?;

    let page = |query: &str| {
        let query = query.to_string();
        let app = &app;
        let admin = &admin;
        async move { app.get(format!("/admin/activity-logs{query}")).acting_as(admin).await }
    };

    page("")
        .await
        .assert_ok()
        .assert_see("renamed the team")
        .assert_see("suspended a user")
        .assert_see("alert(1)")
        .assert_dont_see("<script>alert(1)</script>");
    page("?actor=admin")
        .await
        .assert_see(r#"data-action="admin.user_suspended""#)
        .assert_dont_see(r#"data-action="team.rename""#);
    page("?category=team&from=2026-03-01&to=2026-03-01")
        .await
        .assert_see(r#"data-action="team.rename""#)
        .assert_dont_see(r#"data-action="admin.user_suspended""#);
    page("?q=olivia")
        .await
        .assert_see(r#"data-action="team.rename""#)
        .assert_dont_see(r#"data-action="auth.login_mail_cap_reached""#);
    page(&format!("?team={}", acme.id))
        .await
        .assert_see(r#"data-action="team.rename""#)
        .assert_dont_see(r#"data-action="admin.user_suspended""#);
    page(&format!("?user={}&actor=bogus", owner.id))
        .await
        .assert_ok()
        .assert_see(r#"data-action="team.rename""#)
        .assert_dont_see(r#"data-action="admin.user_suspended""#);
    Ok(())
}

fn write_log(name: &str, text: &str) {
    std::fs::create_dir_all(log_files::dir()).expect("log dir");
    std::fs::write(log_files::dir().join(name), text).expect("log written");
}

#[laravel::test]
async fn the_log_viewer_lists_reads_searches_and_deletes(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let name = "viewer-test.log";
    write_log(
        name,
        "[2026-12-08 10:00:00.000] local.INFO: booted\n[2026-12-08 10:00:01.000] local.ERROR: boom\n",
    );

    app.get("/admin/logs")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see(name);
    app.get(format!("/admin/logs/{name}"))
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("local.ERROR: boom");
    app.get(format!("/admin/logs/{name}?q=ERROR"))
        .acting_as(&admin)
        .await
        .assert_see(r#"data-matches="1""#)
        .assert_see("2:</span> [2026-12-08 10:00:01.000] local.ERROR: boom");
    let download = app.get(format!("/admin/logs/{name}/download")).acting_as(&admin).await;
    download.assert_ok();
    assert!(download.text().contains("booted"));

    app.delete(format!("/admin/logs/{name}"))
        .acting_as(&admin)
        .await
        .assert_redirect_to("/admin/logs")
        .assert_session_has("flash.success", "admin.logs.deleted");
    assert!(!log_files::dir().join(name).exists());
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.log_file_deleted", "actor_id": admin.id }),
    )
    .await;
    Ok(())
}

#[laravel::test]
async fn several_logs_are_deleted_at_once(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    write_log("bulk-a.log", "a\n");
    write_log("bulk-b.log", "b\n");

    app.delete("/admin/logs")
        .acting_as(&admin)
        .form([
            ("files[]", "bulk-a.log"),
            ("files[]", "bulk-b.log"),
            ("files[]", "../.env"),
        ])
        .await
        .assert_redirect_to("/admin/logs")
        .assert_session_has("flash.success", "admin.logs.deleted_many");
    assert!(!log_files::dir().join("bulk-a.log").exists());
    assert!(!log_files::dir().join("bulk-b.log").exists());
    Ok(())
}

#[laravel::test]
async fn anything_but_a_listed_log_is_not_found(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    for path in [
        "/admin/logs/..%2F.env",
        "/admin/logs/%2E%2E%2F%2E%2E%2Fetc%2Fpasswd.log",
        "/admin/logs/.env",
        "/admin/logs/missing.log",
        "/admin/logs/..%2F.env/download",
    ] {
        app.get(path).acting_as(&admin).await.assert_not_found();
    }
    app.delete("/admin/logs/..%2F.env")
        .acting_as(&admin)
        .await
        .assert_not_found();
    Ok(())
}

#[laravel::test]
async fn the_viewer_is_gone_when_its_feature_is_off(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    create!(app::models::Setting {
        key: "features.log_viewer",
        value: json!("false"),
        group: "features"
    })
    .await?;

    app.get("/admin/logs").acting_as(&admin).await.assert_not_found();
    app.get("/admin/dashboard")
        .acting_as(&admin)
        .await
        .assert_dont_see(r#"href="/admin/logs""#);
    Ok(())
}

#[laravel::test]
async fn the_dashboard_shows_recent_signups_activity_and_top_teams(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let mut owner = member("Big Owner", "big@example.com").await?;
    team::create_team(&mut owner, "Biggest").await?.expect("team");
    let biggest = Team::first_where(Team::name.eq("Biggest")).await?.expect("team");
    create!(app::models::TeamUser {
        team_id: biggest.id,
        user_id: member("Second", "second@example.com").await?.id,
        role: "viewer"
    })
    .await?;
    logged(
        "user",
        Some(owner.id),
        "team.create",
        Some(biggest.id),
        "2026-03-01T10:00:00Z",
    )
    .await?;

    app.get("/admin/dashboard")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("data-recent-signups")
        .assert_see(&format!("/admin/users/{}", owner.id))
        .assert_see("created the team")
        .assert_see(&format!(
            r#"/admin/teams/{}">Biggest <span class="pull-right badge bg-purple">2</span>"#,
            biggest.id
        ));
    Ok(())
}
