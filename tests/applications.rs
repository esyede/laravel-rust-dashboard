use app::models::{Admin, Note, Reminder, Task, Team, TeamUser, User};
use app::services::applications::{self, NOTES, REMINDERS, TASKS};
use app::services::{notes, reminders, settings, tasks, team};
use laravel::mail::{self, Message};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;

async fn onboarded(email: &str) -> laravel::Result<User> {
    create!(User {
        name: email.split('@').next().unwrap_or_default(),
        email: email,
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await
}

async fn join(team: &Team, user: &User, role: &str) -> laravel::Result<()> {
    create!(TeamUser {
        team_id: team.id,
        user_id: user.id,
        role: role
    })
    .await?;
    Ok(())
}

/// A team with an owner, an editor and a viewer.
async fn crew() -> laravel::Result<(Team, User, User, User)> {
    let mut owner = onboarded("owner@example.com").await?;
    let team = team::create_team(&mut owner, "Acme").await?.expect("team");
    let editor = onboarded("editor@example.com").await?;
    let viewer = onboarded("viewer@example.com").await?;
    join(&team, &editor, "editor").await?;
    join(&team, &viewer, "viewer").await?;
    Ok((team, owner, editor, viewer))
}

async fn switch_on(team: &Team, owner: &User, key: &str) -> laravel::Result<()> {
    applications::enable(team, owner, applications::spec(key).expect("registered")).await?;
    Ok(())
}

async fn root() -> laravel::Result<Admin> {
    create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await
}

async fn set(key: &str, value: &str) -> laravel::Result<()> {
    settings::update(&[(key.into(), value.into())]).await?.expect("saved");
    Ok(())
}

// ------------------------------------------------------------ catalog

#[laravel::test]
async fn managers_switch_apps_on_for_the_whole_team(app: Application) -> laravel::Result<()> {
    let (team, owner, editor, _) = crew().await?;
    let catalog = format!("/teams/{}/apps", team.id);
    let notes = format!("/teams/{}/notes", team.id);

    app.get(&notes).acting_as(&editor).await.assert_not_found();
    app.get(&catalog)
        .acting_as(&editor)
        .await
        .assert_ok()
        .assert_see(r#"data-app="notes" data-enabled="false""#)
        .assert_see("Ask a team admin to switch it on.");
    app.post(format!("{catalog}/notes"))
        .acting_as(&editor)
        .await
        .assert_session_has("flash.error", "team.forbidden");

    app.post(format!("{catalog}/notes"))
        .acting_as(&owner)
        .await
        .assert_redirect_to(&notes)
        .assert_session_has("flash.success", "apps.catalog.enabled");
    app.assert_database_has("activity_logs", json!({ "action": "app.enabled", "team_id": team.id }))
        .await;
    app.get(&notes)
        .acting_as(&editor)
        .await
        .assert_ok()
        .assert_see(&format!(r#"href="{notes}""#));

    let stranger = onboarded("stranger@example.com").await?;
    app.get(&notes).acting_as(&stranger).await.assert_forbidden();
    app.post(format!("{catalog}/nope"))
        .acting_as(&owner)
        .await
        .assert_session_has("flash.error", "apps.catalog.unavailable");

    create!(Note {
        team_id: team.id,
        user_id: owner.id,
        title: "Kept",
        body: "<p>Still here</p>"
    })
    .await?;
    app.delete(format!("{catalog}/notes"))
        .acting_as(&owner)
        .await
        .assert_session_has("flash.success", "apps.catalog.disabled");
    app.get(&notes).acting_as(&owner).await.assert_not_found();
    app.post(format!("{catalog}/notes")).acting_as(&owner).await;
    app.get(&notes).acting_as(&owner).await.assert_ok().assert_see("Kept");
    Ok(())
}

#[laravel::test]
async fn the_admin_offers_and_withdraws_apps_for_every_team(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let (team, owner, _, _) = crew().await?;
    switch_on(&team, &owner, TASKS).await?;

    app.get("/admin/applications")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see(r#"id="application-tasks""#)
        .assert_see("Used by 1 team")
        .assert_see("One team uses this app.")
        .assert_dont_see("[2,*]")
        .assert_see(r#"data-app-settings="reminders""#);
    app.patch("/admin/applications/tasks")
        .acting_as(&admin)
        .header("HX-Request", "true")
        .form([("enabled", "false")])
        .await
        .assert_ok()
        .assert_see("Withdrawn");
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.application_toggled", "actor_id": admin.id }),
    )
    .await;
    app.get(format!("/teams/{}/tasks", team.id))
        .acting_as(&owner)
        .await
        .assert_not_found();
    app.get(format!("/teams/{}/apps", team.id))
        .acting_as(&owner)
        .await
        .assert_dont_see(r#"data-app="tasks""#);

    app.patch("/admin/applications/tasks")
        .acting_as(&admin)
        .form([("enabled", "true")])
        .await
        .assert_redirect_to("/admin/applications");
    app.get(format!("/teams/{}/tasks", team.id))
        .acting_as(&owner)
        .await
        .assert_ok();

    app.patch("/admin/applications/reminders/settings")
        .acting_as(&admin)
        .form([("settings[limits__reminders]", "0")])
        .await
        .assert_status(422);
    app.patch("/admin/applications/reminders/settings")
        .acting_as(&admin)
        .form([("settings[limits__reminders]", "3")])
        .await
        .assert_redirect_to("/admin/applications");
    assert_eq!(app.scope(settings::Settings::load).await?.int("limits.reminders"), 3);
    app.patch("/admin/applications/nope")
        .acting_as(&admin)
        .form([("enabled", "true")])
        .await
        .assert_not_found();
    Ok(())
}

#[laravel::test]
async fn a_plan_can_withhold_an_app(app: Application) -> laravel::Result<()> {
    let (team, owner, _, _) = crew().await?;
    switch_on(&team, &owner, TASKS).await?;
    set("features.billing", "true").await?;
    create!(app::models::Plan {
        code: "free",
        name: "Free",
        is_active: true,
        is_default: true,
        entitlements: Some(r#"{"allows":{"app_tasks":false},"limits":{"notes":1}}"#.to_string())
    })
    .await?;

    app.get(format!("/teams/{}/tasks", team.id))
        .acting_as(&owner)
        .await
        .assert_not_found();
    app.get(format!("/teams/{}/apps", team.id))
        .acting_as(&owner)
        .await
        .assert_see("Not in your plan")
        .assert_see("Upgrade plan");
    app.post(format!("/teams/{}/apps/tasks", team.id))
        .acting_as(&owner)
        .await
        .assert_session_has("flash.error", "apps.catalog.unavailable");

    switch_on(&team, &owner, NOTES).await?;
    let notes = format!("/teams/{}/notes", team.id);
    app.post(&notes)
        .acting_as(&owner)
        .form([("title", "One"), ("body", "")])
        .await
        .assert_session_has("flash.success", "apps.notes.created");
    app.post(&notes)
        .acting_as(&owner)
        .form([("title", "Two"), ("body", "")])
        .await
        .assert_redirect_to(&notes);
    app.assert_database_count("notes", 1).await;
    Ok(())
}

// -------------------------------------------------------------- notes

#[laravel::test]
async fn members_write_notes_and_only_authors_or_managers_delete_them(app: Application) -> laravel::Result<()> {
    let (team, owner, editor, viewer) = crew().await?;
    switch_on(&team, &owner, NOTES).await?;
    let notes = format!("/teams/{}/notes", team.id);

    app.get(format!("{notes}/create"))
        .acting_as(&viewer)
        .await
        .assert_forbidden();
    app.post(&notes)
        .acting_as(&editor)
        .form([("title", ""), ("body", "")])
        .await
        .assert_status(422)
        .assert_see("Give the note a title.");
    app.post(&notes)
        .acting_as(&editor)
        .form([
            ("title", "Runbook"),
            (
                "body",
                r#"<p>Restart <strong>nginx</strong></p><script>alert(1)</script>"#,
            ),
        ])
        .await
        .assert_session_has("flash.success", "apps.notes.created");
    let note = Note::first_where(Note::team_id.eq(team.id)).await?.expect("note");
    assert_eq!(note.body, "<p>Restart <strong>nginx</strong></p>");
    app.get(format!("{notes}/{}", note.id))
        .acting_as(&viewer)
        .await
        .assert_ok()
        .assert_see("<strong>nginx</strong>")
        .assert_dont_see("alert(1)");

    app.post(format!("{notes}/{}/pin", note.id))
        .acting_as(&viewer)
        .await
        .assert_session_has("flash.error", "team.forbidden");
    app.post(format!("{notes}/{}/pin", note.id))
        .acting_as(&owner)
        .await
        .assert_session_has("flash.success", "apps.notes.pinned");
    app.get(&notes).acting_as(&viewer).await.assert_see("data-pinned-notes");
    app.get(format!("{notes}?q=nginx"))
        .acting_as(&viewer)
        .await
        .assert_see("Runbook");
    app.get(format!("{notes}?q=missing"))
        .acting_as(&viewer)
        .await
        .assert_see("No notes match your search.");

    app.patch(format!("{notes}/{}", note.id))
        .acting_as(&owner)
        .form([("title", "Runbook v2"), ("body", "<p>Reload</p>")])
        .await
        .assert_session_has("flash.success", "apps.notes.saved");
    assert_eq!(Note::find(note.id).await?.unwrap().updated_by, Some(owner.id));

    let other = create!(Note {
        team_id: team.id,
        user_id: owner.id,
        title: "Owner's",
        body: ""
    })
    .await?;
    app.delete(format!("{notes}/{}", other.id))
        .acting_as(&editor)
        .await
        .assert_session_has("flash.error", "team.forbidden");
    app.delete(format!("{notes}/{}", note.id))
        .acting_as(&editor)
        .await
        .assert_session_has("flash.success", "apps.notes.deleted");
    app.assert_database_has("activity_logs", json!({ "action": "note.deleted", "team_id": team.id }))
        .await;

    let mut elsewhere_owner = onboarded("else@example.com").await?;
    let elsewhere = team::create_team(&mut elsewhere_owner, "Else").await?.expect("team");
    switch_on(&elsewhere, &elsewhere_owner, NOTES).await?;
    app.get(format!("/teams/{}/notes/{}", elsewhere.id, other.id))
        .acting_as(&elsewhere_owner)
        .await
        .assert_not_found();
    Ok(())
}

// -------------------------------------------------------------- tasks

#[laravel::test]
async fn tasks_are_assigned_completed_and_limited(app: Application) -> laravel::Result<()> {
    let (team, owner, editor, viewer) = crew().await?;
    switch_on(&team, &owner, TASKS).await?;
    set("limits.open_tasks", "2").await?;
    let tasks = format!("/teams/{}/tasks", team.id);
    let stranger = onboarded("stranger@example.com").await?;

    app.post(&tasks)
        .acting_as(&owner)
        .form([("title", "Ship it"), ("assignee_id", &stranger.id.to_string())])
        .await
        .assert_invalid(&["assignee_id"]);
    app.post(&tasks)
        .acting_as(&viewer)
        .form([("title", "Nope")])
        .await
        .assert_session_has("flash.error", "team.forbidden");
    app.post(&tasks)
        .acting_as(&owner)
        .form([
            ("title", "Ship it"),
            ("assignee_id", editor.id.to_string().as_str()),
            ("priority", "high"),
            ("due_on", "2030-01-15"),
        ])
        .await
        .assert_session_has("flash.success", "apps.tasks.created");
    app.assert_database_has(
        "notifications",
        json!({ "user_id": editor.id, "type": "apps.task_assigned" }),
    )
    .await;
    let task = Task::first_where(Task::team_id.eq(team.id)).await?.expect("task");
    assert_eq!(task.priority, "high");

    app.get(format!("{tasks}?assignee=me"))
        .acting_as(&editor)
        .await
        .assert_ok()
        .assert_see("Ship it");
    app.get(format!("{tasks}?assignee=me"))
        .acting_as(&owner)
        .await
        .assert_see("No tasks match these filters.");

    app.post(&tasks)
        .acting_as(&editor)
        .form([("title", "Second")])
        .await
        .assert_session_has("flash.success", "apps.tasks.created");
    app.post(&tasks).acting_as(&editor).form([("title", "Third")]).await;
    app.assert_database_count("tasks", 2).await;

    app.post(format!("{tasks}/{}/completion", task.id))
        .acting_as(&editor)
        .await
        .assert_session_has("flash.success", "apps.tasks.completed");
    assert!(Task::find(task.id).await?.unwrap().completed_at.is_some());
    app.post(&tasks).acting_as(&editor).form([("title", "Third")]).await;
    app.delete(format!("{tasks}/{}/completion", task.id))
        .acting_as(&editor)
        .await
        .assert_session_has(
            "flash.error",
            "Your team has reached its limit of 2 open tasks. Finish or delete some, or upgrade the plan.",
        );

    let third = Task::first_where(Task::title.eq("Third")).await?.expect("third");
    app.delete(format!("{tasks}/{}", task.id))
        .acting_as(&editor)
        .await
        .assert_session_has("flash.error", "team.forbidden");
    app.delete(format!("{tasks}/{}", third.id))
        .acting_as(&editor)
        .await
        .assert_session_has("flash.success", "apps.tasks.deleted");

    team::remove_member(team::ROLE_OWNER, &team, &editor)
        .await?
        .expect("removed");
    assert_eq!(Task::find(task.id).await?.unwrap().assignee_id, None);
    Ok(())
}

#[laravel::test]
async fn assignees_hear_once_when_a_task_falls_due(app: Application) -> laravel::Result<()> {
    let (team, owner, editor, _) = crew().await?;
    switch_on(&team, &owner, TASKS).await?;
    let today = laravel::time::today();
    let due = create!(Task {
        team_id: team.id,
        title: "Renew domain",
        assignee_id: editor.id,
        created_by: owner.id,
        due_on: today.checked_add(1.day())?
    })
    .await?;

    assert_eq!(tasks::notify_due().await?, 0);
    app.travel(1.day());
    assert_eq!(tasks::notify_due().await?, 1);
    assert_eq!(tasks::notify_due().await?, 0);
    app.assert_database_has(
        "notifications",
        json!({ "user_id": editor.id, "type": "apps.task_due" }),
    )
    .await;
    assert!(Task::find(due.id).await?.unwrap().due_notified_at.is_some());
    Ok(())
}

// ---------------------------------------------------------- reminders

#[laravel::test]
async fn reminders_go_out_on_time_and_repeat(app: Application) -> laravel::Result<()> {
    let (team, owner, editor, viewer) = crew().await?;
    switch_on(&team, &owner, REMINDERS).await?;
    let mail = mail::fake();
    let page = format!("/teams/{}/reminders", team.id);
    let at = laravel::now()
        .checked_add(2.hours())?
        .strftime("%Y-%m-%dT%H:%M")
        .to_string();

    app.post(&page)
        .acting_as(&editor)
        .form([("title", "Standup"), ("audience", "team"), ("starts_at", at.as_str())])
        .await
        .assert_invalid(&["audience"]);
    app.post(&page)
        .acting_as(&editor)
        .form([("title", "Late"), ("starts_at", "2001-01-01T09:00")])
        .await
        .assert_invalid(&["starts_at"]);
    app.post(&page)
        .acting_as(&owner)
        .form([
            ("title", "Standup"),
            ("note", "Bring blockers"),
            ("audience", "team"),
            ("frequency", "daily"),
            ("starts_at", at.as_str()),
        ])
        .await
        .assert_session_has("flash.success", "apps.reminders.created");
    let reminder = Reminder::first_where(Reminder::team_id.eq(team.id))
        .await?
        .expect("reminder");

    assert_eq!(reminders::send_due().await?, 0);
    app.travel(3.hours());
    assert_eq!(reminders::send_due().await?, 1);
    assert_eq!(reminders::send_due().await?, 0);
    for member in [&owner, &editor, &viewer] {
        app.assert_database_has(
            "notifications",
            json!({ "user_id": member.id, "type": "apps.reminder" }),
        )
        .await;
    }
    mail.assert_queued_times::<Message>(3);
    mail.assert_queued_where::<Message>(|sent| {
        sent.has_to("viewer@example.com")
            && sent.subject() == "Reminder: Standup"
            && sent.html().is_some_and(|html| html.contains("Bring blockers"))
    });
    let next = Reminder::find(reminder.id)
        .await?
        .unwrap()
        .next_run_at
        .expect("repeats");
    assert_eq!(next, reminder.starts_at.checked_add(24.hours())?);

    // Switched off: the occurrence passes unsent and the schedule moves on.
    app.delete(format!("/teams/{}/apps/reminders", team.id))
        .acting_as(&owner)
        .await;
    app.travel(1.day());
    // A run of its own, as the scheduler's: the first ones read the switch.
    assert_eq!(app.scope(reminders::send_due).await?, 0);
    mail.assert_queued_times::<Message>(3);
    assert!(Reminder::find(reminder.id).await?.unwrap().next_run_at > Some(next));
    Ok(())
}

#[laravel::test]
async fn a_one_off_reminder_stops_and_counts_against_the_limit_until_then(app: Application) -> laravel::Result<()> {
    let (team, owner, editor, _) = crew().await?;
    switch_on(&team, &owner, REMINDERS).await?;
    set("limits.reminders", "1").await?;
    let _mail = mail::fake();
    let page = format!("/teams/{}/reminders", team.id);
    let at = laravel::now()
        .checked_add(1.hour())?
        .strftime("%Y-%m-%dT%H:%M")
        .to_string();

    app.post(&page)
        .acting_as(&editor)
        .form([("title", "Call the bank"), ("starts_at", at.as_str())])
        .await
        .assert_session_has("flash.success", "apps.reminders.created");
    app.post(&page)
        .acting_as(&editor)
        .form([("title", "Second"), ("starts_at", at.as_str())])
        .await
        .assert_session_has(
            "flash.error",
            "Your team has reached its limit of 1 scheduled reminders. Delete some or upgrade the plan.",
        );

    app.travel(2.hours());
    assert_eq!(reminders::send_due().await?, 1);
    let sent = Reminder::first_where(Reminder::team_id.eq(team.id))
        .await?
        .expect("reminder");
    assert_eq!(sent.next_run_at, None);
    app.assert_database_has(
        "notifications",
        json!({ "user_id": editor.id, "type": "apps.reminder" }),
    )
    .await;
    app.assert_database_missing("notifications", json!({ "user_id": owner.id, "type": "apps.reminder" }))
        .await;
    app.get(format!("{page}?status=stopped"))
        .acting_as(&editor)
        .await
        .assert_see("Call the bank");

    app.delete(format!("{page}/{}", sent.id))
        .acting_as(&owner)
        .await
        .assert_session_has("flash.success", "apps.reminders.deleted");
    Ok(())
}

#[laravel::test]
async fn monthly_reminders_keep_their_day_after_short_months(_app: Application) -> laravel::Result<()> {
    let start: laravel::time::Timestamp = "2027-01-31T09:00:00Z".parse()?;
    let next = |after: &str| -> laravel::Result<Option<laravel::time::Timestamp>> {
        reminders::next_occurrence(start, "Asia/Jakarta", "monthly", after.parse()?)
    };
    assert_eq!(next("2027-01-01T00:00:00Z")?, Some(start));
    assert_eq!(next("2027-01-31T09:00:00Z")?, Some("2027-02-28T09:00:00Z".parse()?));
    assert_eq!(next("2027-02-28T09:00:00Z")?, Some("2027-03-31T09:00:00Z".parse()?));
    assert_eq!(next("2027-06-15T00:00:00Z")?, Some("2027-06-30T09:00:00Z".parse()?));
    assert_eq!(
        reminders::next_occurrence(start, "UTC", "once", "2027-02-01T00:00:00Z".parse()?)?,
        None
    );
    Ok(())
}

#[laravel::test]
async fn a_member_who_leaves_stops_their_own_reminders(app: Application) -> laravel::Result<()> {
    let (team, owner, editor, _) = crew().await?;
    switch_on(&team, &owner, REMINDERS).await?;
    let at = laravel::now().checked_add(1.day())?.timestamp();
    let mine = create!(Reminder {
        team_id: team.id,
        user_id: editor.id,
        title: "Mine",
        audience: "me",
        frequency: "once",
        timezone: "UTC",
        starts_at: at,
        next_run_at: at
    })
    .await?;
    team::leave_team(&editor, &team).await?.expect("left");
    assert_eq!(Reminder::find(mine.id).await?.unwrap().next_run_at, None);
    app.get(format!("/teams/{}/reminders", team.id))
        .acting_as(&editor)
        .await
        .assert_forbidden();
    Ok(())
}

#[laravel::test]
async fn a_reminder_whose_recipients_cannot_be_read_stays_due(app: Application) -> laravel::Result<()> {
    let (team, owner, _, _) = crew().await?;
    switch_on(&team, &owner, REMINDERS).await?;
    let _mail = mail::fake();
    let at = laravel::now().checked_add(1.hour())?.timestamp();
    let input = reminders::ReminderInput {
        title: "Standup".into(),
        note: None,
        audience: "team",
        frequency: "once",
        timezone: "UTC".into(),
        starts_at: at,
    };
    let reminder = reminders::create(&team, &owner, input).await?.expect("created");
    app.travel(2.hours());

    laravel::db::query!("ALTER TABLE team_user RENAME TO team_user_gone")
        .statement()
        .await?;
    let failed = reminders::send_due().await;
    laravel::db::query!("ALTER TABLE team_user_gone RENAME TO team_user")
        .statement()
        .await?;
    // There an ALTER commits the test's transaction, which claims nest in.
    if matches!(
        laravel::db::default_connection()?.driver(),
        laravel::db::Driver::MySql | laravel::db::Driver::MariaDb
    ) {
        laravel::db::query!("SET autocommit = 0").statement().await?;
    }
    assert!(failed.is_err());
    assert!(Reminder::find(reminder.id).await?.unwrap().next_run_at.is_some());
    assert_eq!(reminders::send_due().await?, 1);
    Ok(())
}

#[laravel::test]
async fn an_edit_of_a_deleted_row_is_not_reported_as_saved(_app: Application) -> laravel::Result<()> {
    let (team, owner, _, _) = crew().await?;
    let input = || tasks::TaskInput {
        title: "Ship".into(),
        description: None,
        priority: "normal",
        assignee: None,
        due_on: None,
    };
    let mut task = tasks::create(&team, &owner, input()).await?.expect("task");
    Task::query().filter(Task::id.eq(task.id)).delete().await?;
    let edit = tasks::TaskInput {
        title: "Ship it".into(),
        ..input()
    };
    assert!(tasks::save(&team, &mut task, &owner, edit).await.is_err());

    let mut note = notes::create(&team, &owner, "Plan", "x").await?.expect("note");
    Note::query().filter(Note::id.eq(note.id)).delete().await?;
    assert!(notes::save(&mut note, &owner, "Plan B", "y").await.is_err());

    let schedule = || reminders::ReminderInput {
        title: "Pay".into(),
        note: None,
        audience: "me",
        frequency: "monthly",
        timezone: "UTC".into(),
        starts_at: laravel::now().timestamp(),
    };
    let mut reminder = reminders::create(&team, &owner, schedule()).await?.expect("reminder");
    Reminder::query().filter(Reminder::id.eq(reminder.id)).delete().await?;
    assert!(reminders::save(&team, &mut reminder, schedule()).await.is_err());
    Ok(())
}
