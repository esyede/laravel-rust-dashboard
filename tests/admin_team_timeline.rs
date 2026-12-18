use app::models::{ActivityLog, Admin, Invoice, Notification, PaymentEvent, Team, TeamUser, User};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;

async fn root() -> laravel::Result<Admin> {
    create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await
}

async fn acme() -> laravel::Result<(Team, User)> {
    let owner = create!(User {
        name: "Olive",
        email: "olive@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    let team = create!(Team {
        name: "Acme",
        owner_id: owner.id
    })
    .await?;
    create!(TeamUser {
        team_id: team.id,
        user_id: owner.id,
        role: "owner"
    })
    .await?;
    Ok((team, owner))
}

#[laravel::test]
async fn the_team_page_tells_what_happened_to_the_team(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let (team, owner) = acme().await?;
    let (other, _) = {
        let stranger = create!(User {
            name: "Sam",
            email: "sam@example.com",
            locale: "en",
            terms_accepted_at: laravel::now()
        })
        .await?;
        (
            create!(Team {
                name: "Other",
                owner_id: stranger.id
            })
            .await?,
            stranger,
        )
    };
    create!(ActivityLog {
        actor_type: "user",
        actor_id: owner.id,
        team_id: team.id,
        action: "team.rename",
        category: "team"
    })
    .await?;
    create!(ActivityLog {
        actor_type: "admin",
        actor_id: admin.id,
        subject_type: "team",
        subject_id: team.id,
        action: "admin.invoice_marked_paid",
        category: "admin",
        properties: Some(json!({ "invoice": "INV-202612-0001", "reason": "bank transfer" }))
    })
    .await?;
    create!(ActivityLog {
        actor_type: "user",
        actor_id: owner.id,
        team_id: other.id,
        action: "team.delete",
        category: "team"
    })
    .await?;
    let invoice = create!(Invoice {
        number: "INV-202612-0001",
        team_id: Some(team.id),
        plan_id: 1,
        plan_name: "Pro",
        period: "monthly",
        kind: "new",
        status: "paid",
        amount: 50_000,
        paid_at: laravel::now()
    })
    .await?;
    for outcome in ["opened", "duplicate"] {
        create!(PaymentEvent {
            gateway: "tripay",
            source: "callback",
            invoice_id: invoice.id,
            outcome: outcome,
            payload: "{}",
            created_at: laravel::now()
        })
        .await?;
    }
    for (title, url) in [
        (
            "Pro is active",
            format!("/teams/{}/billing/invoices/{}", team.id, invoice.id),
        ),
        ("About another team", format!("/teams/{}0/billing", team.id)),
    ] {
        create!(Notification {
            user_id: owner.id,
            kind: "billing.paid",
            title: title,
            body: "",
            data: Some(json!({ "url": url }))
        })
        .await?;
    }

    let page = app.get(format!("/admin/teams/{}", team.id)).acting_as(&admin).await;
    page.assert_ok()
        .assert_see_html(r#"<table class="table table-hover activity-table" data-timeline>"#)
        .assert_see_html(r#"<tr data-event="activity">"#)
        .assert_see_html(r#"<tr data-event="notification">"#)
        .assert_see("bank transfer")
        .assert_see("Invoice raised")
        .assert_see("Invoice paid")
        .assert_see(r#"data-outcome="duplicate""#)
        .assert_dont_see(r#"data-outcome="opened""#)
        .assert_see("Pro is active")
        .assert_dont_see("About another team")
        .assert_see(r#"data-subscription"#);
    assert!(!page.text().contains("team.delete") && !page.text().contains("deleted the team"));
    Ok(())
}

#[laravel::test]
async fn the_timeline_pages_back_in_time(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let (team, owner) = acme().await?;
    for _ in 0..35 {
        create!(ActivityLog {
            actor_type: "user",
            actor_id: owner.id,
            team_id: team.id,
            action: "team.rename",
            category: "team"
        })
        .await?;
        app.travel(1.minute());
    }
    let first = app.get(format!("/admin/teams/{}", team.id)).acting_as(&admin).await;
    first.assert_ok();
    let text = first.text();
    assert_eq!(text.matches(r#"data-event="activity""#).count(), 30);
    let older = text
        .split(r#"href=""#)
        .find_map(|rest| rest.strip_prefix(&format!("/admin/teams/{}?before=", team.id)))
        .and_then(|rest| rest.split('"').next())
        .expect("an older page");
    let second = app
        .get(format!(
            "/admin/teams/{}?before={}",
            team.id,
            older.replace("&amp;", "&")
        ))
        .acting_as(&admin)
        .await;
    second
        .assert_ok()
        .assert_dont_see("data-older")
        .assert_see("Back to the newest");
    assert_eq!(second.text().matches(r#"data-event="activity""#).count(), 5);
    Ok(())
}

#[laravel::test]
async fn events_of_one_moment_are_not_lost_at_a_page_break(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let (team, owner) = acme().await?;
    let at = laravel::now().timestamp();
    for _ in 0..45 {
        create!(ActivityLog {
            actor_type: "user",
            actor_id: owner.id,
            team_id: team.id,
            action: "team.rename",
            category: "team",
            created_at: at
        })
        .await?;
    }
    let mut shown = 0;
    let mut url = format!("/admin/teams/{}", team.id);
    for _ in 0..3 {
        let page = app.get(&url).acting_as(&admin).await;
        let text = page.text();
        shown += text.matches(r#"data-event="activity""#).count();
        let Some(older) = text
            .split(r#"href=""#)
            .find_map(|rest| rest.strip_prefix(&format!("/admin/teams/{}?before=", team.id)))
            .and_then(|rest| rest.split('"').next())
        else {
            break;
        };
        url = format!("/admin/teams/{}?before={}", team.id, older.replace("&amp;", "&"));
    }
    assert_eq!(shown, 45);
    Ok(())
}
