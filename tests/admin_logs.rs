use app::models::{ActivityLog, Admin, Team, User};
use app::services::{log_files, team};
use laravel::model::create;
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
        .assert_dont_see_html("<script>alert(1)</script>")
        .assert_see(r#"<option value="team.rename">renamed the team</option>"#);
    page("?actorType=admin")
        .await
        .assert_see(r#"data-action="admin.user_suspended""#)
        .assert_dont_see(r#"data-action="team.rename""#)
        // Each facet counts with the other filters applied, not its own.
        .assert_see(r#"data-facet="actor:user" data-count="1""#)
        .assert_see(r#"data-facet="category:admin" data-count="1""#)
        .assert_dont_see(r#"data-facet="category:team""#);
    page("?category=team&from=2026-03-01&to=2026-03-01")
        .await
        .assert_see(r#"data-action="team.rename""#)
        .assert_dont_see(r#"data-action="admin.user_suspended""#);
    page("?q=olivia&from=2026-01-01")
        .await
        .assert_see(r#"data-action="team.rename""#)
        .assert_dont_see(r#"data-action="auth.login_mail_cap_reached""#);
    // Without dates a search covers the last 30 days only, shown in the filter.
    page("?q=olivia")
        .await
        .assert_dont_see(r#"data-action="team.rename""#)
        .assert_see(r#"name="from" value="20"#);
    page(&format!("?team={}", acme.id))
        .await
        .assert_see(r#"data-action="team.rename""#)
        .assert_dont_see(r#"data-action="admin.user_suspended""#);
    page(&format!("?user={}&actorType=bogus", owner.id))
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
        "[2026-12-08 10:00:00.000] local.INFO: booted\n[2026-12-08 10:00:01.000] local.ERROR: boom\n  at worker.rs:42\n",
    );

    app.get("/admin/logs")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see(r#"data-log="viewer-test.log""#);
    app.get(format!("/admin/logs/{name}"))
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("booted")
        .assert_see("boom")
        .assert_see("at worker.rs:42")
        .assert_see(r#"data-level="error" data-count="1""#)
        .assert_see(r#"data-level="info" data-count="1""#);
    app.get(format!("/admin/logs/{name}?q=boom"))
        .acting_as(&admin)
        .await
        .assert_see("boom")
        .assert_dont_see("booted");
    let download = app.get(format!("/admin/logs/{name}/download")).acting_as(&admin).await;
    download.assert_ok();
    assert!(download.text().contains("booted"));
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.log_downloaded", "actor_id": admin.id }),
    )
    .await;
    let downloaded = ActivityLog::first_where(ActivityLog::action.eq("admin.log_downloaded"))
        .await?
        .expect("logged");
    assert_eq!(downloaded.properties, Some(json!({ "file": name })));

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
async fn a_file_filters_by_level_day_and_hour(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let name = "filters-test.log";
    write_log(
        name,
        "2026-12-07T23:30:00.100000Z INFO request{id=1}: app: late-night\n\
         2026-12-08T09:15:00.200000Z WARN request{id=2}: app: morning-warning\n\
         2026-12-08T14:00:00Z ERROR request{id=3}: laravel::errors: afternoon-failure\n",
    );
    let page = |query: &str| app.get(format!("/admin/logs/{name}?{query}")).acting_as(&admin);

    page("levels=error,warning")
        .await
        .assert_see("afternoon-failure")
        .assert_see("morning-warning")
        .assert_dont_see("late-night");
    page("levels=bogus").await.assert_see("late-night");
    page("from=2026-12-08&to=2026-12-08")
        .await
        .assert_see("morning-warning")
        .assert_dont_see("late-night")
        .assert_see(r#"data-level="info" data-count="0""#);
    page("hour_from=22&hour_to=10")
        .await
        .assert_see("late-night")
        .assert_see("morning-warning")
        .assert_dont_see("afternoon-failure");
    page("levels=warning")
        .await
        .assert_see("2026-12-08 09:15:00.200")
        .assert_see(r#"data-entry-level="warning""#);
    std::fs::remove_file(log_files::dir().join(name)).ok();
    Ok(())
}

#[laravel::test]
async fn search_all_finds_lines_across_files(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    write_log("search-a.log", "[2026-12-08 10:00:00.000] local.INFO: needle-7f3 one\n");
    write_log("search-b.log", "noise\n2026-12-01T10:00:00Z INFO app: needle-7f3 two\n");

    app.get("/admin/logs")
        .acting_as(&admin)
        .await
        .assert_see("Select a file or start searching");
    app.get("/admin/logs?q=needle-7f3")
        .acting_as(&admin)
        .await
        .assert_see(r#"data-matches="2""#)
        .assert_see("search-a.log:1")
        .assert_see("search-b.log:2");
    app.get("/admin/logs?q=needle-7f3&from=2026-12-05")
        .acting_as(&admin)
        .await
        .assert_see(r#"data-matches="1""#)
        .assert_see("search-a.log:1")
        .assert_dont_see("search-b.log:2");
    for file in ["search-a.log", "search-b.log"] {
        std::fs::remove_file(log_files::dir().join(file)).ok();
    }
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
            r#"<li style="--w: 100%"><span><a href="/admin/teams/{}">Biggest</a></span><b>2</b></li>"#,
            biggest.id
        ));
    Ok(())
}

#[laravel::test]
async fn the_search_reads_the_properties_too(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    create!(ActivityLog {
        actor_type: "admin",
        actor_id: Some(admin.id),
        action: "admin.log_file_deleted",
        category: ActivityLog::category_of("admin.log_file_deleted"),
        properties: json!({ "file": "worker-zebra.log" }),
        ip: "10.0.0.1",
        created_at: laravel::now()
    })
    .await?;
    app.get("/admin/activity-logs?q=zebra")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see(r#"data-action="admin.log_file_deleted""#);
    app.get("/admin/activity-logs?q=nothing-like-it")
        .acting_as(&admin)
        .await
        .assert_dont_see(r#"data-action="admin.log_file_deleted""#);
    Ok(())
}

#[laravel::test]
async fn a_deep_activity_page_keeps_the_order(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    // The later the entry was written, the older its time.
    for i in 0..30 {
        let at = format!("2026-03-01T10:{:02}:00Z", 59 - i);
        logged("system", None, &format!("deep.n{i:02}"), None, &at).await?;
    }
    for (query, want) in [
        ("", ["04", "03", "02", "01", "00"]),
        ("&from=2026-01-01", ["25", "26", "27", "28", "29"]),
    ] {
        let page = app
            .get(format!(
                "/admin/activity-logs?actorType=system&per_page=25&page=2{query}"
            ))
            .acting_as(&admin)
            .await;
        let body = page.assert_ok().text();
        let got: Vec<&str> = body
            .split(r#"data-action="deep.n"#)
            .skip(1)
            .map(|rest| &rest[..2])
            .collect();
        assert_eq!(got, want, "page 2 {query}");
    }
    app.get("/admin/activity-logs?actorType=system&page=9")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_dont_see(r#"data-action="deep."#);
    Ok(())
}
