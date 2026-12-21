use app::models::{Admin, Invoice, PaymentChannel, PaymentEvent, Plan, Subscription, Team, User};
use app::services::payment_gateways::tripay_signature;
use app::services::{billing, entitlements, settings, team};
use laravel::db::{self, col, values};
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, Timestamp};

async fn setup() -> laravel::Result<(User, Team, Plan)> {
    settings::update(&[
        ("features.billing".into(), "true".into()),
        ("tripay.merchant_code".into(), "T0001".into()),
        ("tripay.api_key".into(), "api-key".into()),
        ("tripay.private_key".into(), "private-key".into()),
    ])
    .await?
    .ok();
    let mut owner = create!(User {
        name: "Taylor",
        email: "taylor@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    let team = team::create_team(&mut owner, "Acme").await?.expect("team");
    let plan = create!(Plan {
        code: "pro",
        name: "Pro",
        price_monthly: 150_000u64,
        price_yearly: 1_500_000u64,
        is_active: true,
        entitlements: Some(r#"{"limits":{"team_invites":25}}"#.to_string())
    })
    .await?;
    create!(PaymentChannel {
        code: "BRIVA",
        name: "BRI Virtual Account",
        group_name: "Virtual Account",
        gateway: "tripay",
        gateway_code: "BRIVA",
        is_active: true
    })
    .await?;
    Ok((owner, team, plan))
}

fn transaction() -> serde_json::Value {
    json!({ "success": true, "message": "", "data": {
        "reference": "T0001REF1", "fee_customer": 4250, "pay_code": "1234567890",
        "status": "UNPAID", "expired_time": 4102444800i64,
        "instructions": [{ "title": "ATM", "steps": ["Insert <b>card</b>"] }],
    }})
}

async fn callback(app: &Application, body: serde_json::Value) -> laravel::testing::TestResponse {
    let raw = body.to_string();
    app.post("/api/webhooks/tripay")
        .header("X-Callback-Event", "payment_status")
        .header("X-Callback-Signature", tripay_signature(raw.as_bytes()).await.unwrap())
        .header("Content-Type", "application/json")
        .body(raw)
        .await
}

#[laravel::test]
async fn an_owner_subscribes_and_pays_through_tripay(app: Application) -> laravel::Result<()> {
    let (owner, team, plan) = setup().await?;
    let http = client::fake().with("tripay.co.id/api-sandbox/transaction/create", transaction());
    let base = format!("/teams/{}/billing", team.id);

    app.get(&base)
        .acting_as(&owner)
        .await
        .assert_ok()
        .assert_see(&format!(r#"data-plan="{}""#, plan.id));
    app.post(format!("{base}/checkout"))
        .acting_as(&owner)
        .form([("plan", plan.id.to_string()), ("period", "monthly".into())])
        .await
        .assert_redirect();
    let invoice = Invoice::first_where(Invoice::team_id.eq(team.id)).await?.unwrap();
    assert_eq!(
        (invoice.amount, invoice.status.as_str(), invoice.kind.as_str()),
        (150_000, "unpaid", "new")
    );

    let page = format!("{base}/invoices/{}", invoice.number);
    app.get(&page)
        .acting_as(&owner)
        .await
        .assert_ok()
        .assert_see(r#"data-channel="BRIVA""#);
    app.post(format!("{page}/pay"))
        .acting_as(&owner)
        .form([("method", "BRIVA")])
        .await
        .assert_redirect_to(&page);
    http.assert_sent(|request| {
        request.data()["merchant_ref"] == format!("{}-1", invoice.number) && request.data()["amount"] == "150000"
    });
    app.get(&page)
        .acting_as(&owner)
        .await
        .assert_see("1234567890")
        .assert_see("Insert card");

    callback(
        &app,
        json!({ "reference": "T0001REF1", "merchant_ref": format!("{}-1", invoice.number), "status": "PAID",
                "total_amount": 1, "fee_customer": 0 }),
    )
    .await
    .assert_status(422);
    // A payment made during maintenance is still recorded.
    settings::update(&[("app.maintenance".into(), "true".into())])
        .await?
        .ok();
    callback(
        &app,
        json!({ "reference": "T0001REF1", "merchant_ref": format!("{}-1", invoice.number), "status": "PAID",
                "total_amount": 154_250, "fee_customer": 4250 }),
    )
    .await
    .assert_ok()
    .assert_json_path("success", true);
    let paid = Invoice::find(invoice.id).await?.unwrap();
    assert_eq!((paid.status.as_str(), paid.total_amount), ("paid", 154_250));
    let status = billing::status(&team).await?;
    assert_eq!(status.state, billing::ACTIVE);
    assert_eq!(entitlements::team_limit(&team, "team_invites").await?, 25);
    app.assert_database_has("notifications", json!({ "user_id": owner.id, "type": "billing.paid" }))
        .await;

    app.post("/api/webhooks/tripay")
        .header("X-Callback-Event", "payment_status")
        .header("X-Callback-Signature", "bad")
        .body("{}")
        .await
        .assert_status(401);
    app.post("/api/webhooks/tripay")
        .header("X-Callback-Event", "payment_status")
        .await
        .assert_status(401);
    callback(&app, json!({}))
        .await
        .assert_status(404)
        .assert_json_path("success", false);
    Ok(())
}

#[laravel::test]
async fn only_the_owner_manages_billing(app: Application) -> laravel::Result<()> {
    let (_owner, team, _) = setup().await?;
    let stranger = create!(User {
        name: "Sam",
        email: "sam@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    app.get(format!("/teams/{}/billing", team.id))
        .acting_as(&stranger)
        .await
        .assert_forbidden();

    // A member who is not the owner sees the page refused, and an action
    // explained.
    let mut member = create!(User {
        name: "Mo",
        email: "mo@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    create!(app::models::TeamUser {
        team_id: team.id,
        user_id: member.id,
        role: "admin"
    })
    .await?;
    laravel::model::update!(member {
        current_team_id: team.id
    })
    .await?;
    app.get(format!("/teams/{}/billing", team.id))
        .acting_as(&member)
        .await
        .assert_forbidden();
    app.post(format!("/teams/{}/billing/cancel", team.id))
        .acting_as(&member)
        .await
        .assert_redirect_to(format!("/teams/{}/billing", team.id))
        .assert_session_has("flash.error", "billing.errors.forbidden");
    Ok(())
}

#[laravel::test]
async fn payment_attempts_on_an_invoice_are_capped(app: Application) -> laravel::Result<()> {
    let (owner, team, plan) = setup().await?;
    let http = client::fake().with("tripay.co.id/api-sandbox/transaction/create", transaction());
    let mut invoice = billing::checkout(&owner, &team, plan.id, "monthly")
        .await?
        .ok()
        .flatten()
        .expect("invoice");
    laravel::model::update!(invoice {
        attempts: billing::MAX_PAYMENT_ATTEMPTS
    })
    .await?;
    app.post(format!("/teams/{}/billing/invoices/{}/pay", team.id, invoice.id))
        .acting_as(&owner)
        .form([("method", "BRIVA")])
        .await
        .assert_session_has("flash.error", "billing.errors.too_many_attempts");
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn checkouts_and_payments_are_throttled(app: Application) -> laravel::Result<()> {
    let (owner, team, _) = setup().await?;
    let checkout = format!("/teams/{}/billing/checkout", team.id);
    for _ in 0..10 {
        app.post(&checkout)
            .acting_as(&owner)
            .form([("plan", "0"), ("period", "monthly")])
            .await
            .assert_redirect();
    }
    app.post(&checkout)
        .acting_as(&owner)
        .form([("plan", "0"), ("period", "monthly")])
        .await
        .assert_status(429);
    Ok(())
}

#[laravel::test]
async fn the_trial_is_once_per_owner(app: Application) -> laravel::Result<()> {
    let (owner, team, plan) = setup().await?;
    let base = format!("/teams/{}/billing", team.id);
    app.post(format!("{base}/trial"))
        .acting_as(&owner)
        .form([("plan", plan.id.to_string())])
        .await
        .assert_session_has("flash.success", "billing.flash.trial_started");
    assert_eq!(billing::status(&team).await?.state, billing::TRIALING);
    db::table("subscriptions")
        .filter(col("team_id").eq(team.id))
        .update(values! { ends_at: laravel::now().timestamp() - SignedDuration::from_hours(1) })
        .await?;
    app.post(format!("{base}/trial"))
        .acting_as(&owner)
        .form([("plan", plan.id.to_string())])
        .await
        .assert_session_has("flash.error", "billing.errors.trial_used");
    Ok(())
}

#[laravel::test]
async fn an_owner_of_two_teams_gets_one_trial(_app: Application) -> laravel::Result<()> {
    let (mut owner, first, plan) = setup().await?;
    settings::update(&[("limits.teams_per_user".into(), "5".into())])
        .await?
        .expect("saved");
    let second = team::create_team(&mut owner, "Second").await?.expect("team");

    billing::start_trial(&owner, &first, plan.id)
        .await?
        .expect("first trial");
    assert_eq!(
        billing::start_trial(&owner, &second, plan.id).await?,
        Err(billing::Error::TrialUsed)
    );
    assert!(billing::subscription_of(second.id).await?.is_none());
    assert_eq!(billing::status(&second).await?.state, billing::FREE);
    Ok(())
}

#[laravel::test]
async fn a_late_payment_of_a_replaced_invoice_keeps_the_newer_plan(app: Application) -> laravel::Result<()> {
    let (owner, team, pro) = setup().await?;
    let business = create!(Plan {
        code: "business",
        name: "Business",
        price_monthly: 300_000u64,
        price_yearly: 3_000_000u64,
        is_active: true
    })
    .await?;
    let paid = |invoice: &Invoice| {
        json!({ "reference": format!("REF-{}", invoice.id), "merchant_ref": format!("{}-1", invoice.number),
                "status": "PAID", "total_amount": invoice.amount, "fee_customer": 0 })
    };
    let replaced = billing::checkout(&owner, &team, pro.id, "monthly")
        .await?
        .unwrap()
        .unwrap();
    let current = billing::checkout(&owner, &team, business.id, "monthly")
        .await?
        .unwrap()
        .unwrap();
    assert_eq!(Invoice::find(replaced.id).await?.unwrap().status, billing::CANCELED);

    callback(&app, paid(&current)).await.assert_ok();
    let before = billing::subscription_of(team.id).await?.unwrap();
    callback(&app, paid(&replaced)).await.assert_ok();

    assert_eq!(Invoice::find(replaced.id).await?.unwrap().status, billing::PAID);
    let after = billing::subscription_of(team.id).await?.unwrap();
    assert_eq!(
        (after.plan_id, after.starts_at, after.ends_at),
        (business.id, before.starts_at, before.ends_at)
    );
    Ok(())
}

#[laravel::test]
async fn the_heartbeat_renews_reminds_and_ends(app: Application) -> laravel::Result<()> {
    let (owner, team, plan) = setup().await?;
    let now = laravel::now().timestamp();
    create!(Subscription {
        team_id: team.id,
        plan_id: plan.id,
        period: "monthly",
        starts_at: Some(now - SignedDuration::from_hours(24 * 28)),
        ends_at: Some(now + SignedDuration::from_hours(48))
    })
    .await?;
    let result = billing::run().await?;
    assert_eq!((result.renewals, result.reminders), (1, 1));
    let renewal = Invoice::first_where(Invoice::team_id.eq(team.id)).await?.unwrap();
    assert_eq!(renewal.kind, "renewal");
    app.assert_database_has(
        "notifications",
        json!({ "user_id": owner.id, "type": "billing.reminder" }),
    )
    .await;
    assert_eq!(billing::run().await?, billing::RunResult::default());

    let ended: Timestamp = now - SignedDuration::from_hours(24 * 10);
    db::table("subscriptions")
        .filter(col("team_id").eq(team.id))
        .update(values! { ends_at: ended })
        .await?;
    let result = billing::run().await?;
    assert_eq!((result.expired, result.ended), (0, 1));
    assert_eq!(billing::status(&team).await?.state, billing::FREE);
    app.assert_database_has("notifications", json!({ "user_id": owner.id, "type": "billing.ended" }))
        .await;
    Ok(())
}

async fn admin() -> laravel::Result<Admin> {
    create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await
}

#[laravel::test]
async fn admins_manage_plans_and_grant_them(app: Application) -> laravel::Result<()> {
    let (_owner, team, pro) = setup().await?;
    let admin = admin().await?;
    app.get("/admin/billing/plans")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see(r#"data-plan="pro""#);
    app.post("/admin/billing/plans")
        .acting_as(&admin)
        .form([
            ("code", "Bad Code"),
            ("name", "Team"),
            ("price_monthly", "99.000"),
            ("is_active", "true"),
        ])
        .await
        .assert_status(422)
        .assert_see(r#"id="code-error""#);
    app.post("/admin/billing/plans")
        .acting_as(&admin)
        .form([
            ("code", "team"),
            ("name", "Team"),
            ("price_monthly", "99.000"),
            ("is_active", "true"),
            ("limit_team_invites", "10"),
            ("limit_api_tokens", "4"),
            ("limit_reminders", "25"),
            ("allow_api", "no"),
            ("allow_app_tasks", "no"),
        ])
        .await
        .assert_redirect_to("/admin/billing/plans")
        .assert_session_has("flash.success", "billing.admin.plan_saved");
    let plan = Plan::first_where(Plan::code.eq("team")).await?.unwrap();
    assert_eq!(plan.price_monthly, 99_000);
    app.get(format!("/admin/billing/plans/{}/edit", plan.id))
        .acting_as(&admin)
        .header("HX-Request", "true")
        .await
        .assert_ok()
        .assert_see(r#"id="plan-form""#)
        .assert_see(r#"class="modal-header""#)
        .assert_dont_see("<html");
    assert_eq!(
        plan.entitlements.as_deref(),
        Some(
            r#"{"limits":{"api_tokens":4,"reminders":25,"team_invites":10},"allows":{"api":false,"app_tasks":false}}"#
        )
    );

    app.post(format!("/admin/billing/teams/{}/grant", team.id))
        .acting_as(&admin)
        .form([("plan", pro.id.to_string()), ("days", "30".into())])
        .await
        .assert_session_has("flash.success", "billing.admin.granted");
    assert_eq!(billing::status(&team).await?.state, billing::ACTIVE);
    app.get("/admin/billing/plans")
        .acting_as(&admin)
        .await
        .assert_see(r#"data-subscribers="1""#);
    app.get("/admin/billing/subscriptions")
        .acting_as(&admin)
        .await
        .assert_see(&format!(r#"data-subscription="{}""#, team.id));
    app.post(format!("/admin/billing/teams/{}/end", team.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.success", "billing.admin.ended");
    assert_eq!(billing::status(&team).await?.state, billing::FREE);
    Ok(())
}

#[laravel::test]
async fn admins_manage_payment_channels(app: Application) -> laravel::Result<()> {
    setup().await?;
    let admin = admin().await?;
    let _http = client::fake().with(
        "tripay.co.id/api-sandbox/merchant/payment-channel",
        json!({ "success": true, "message": "", "data": [
            { "group": "Virtual Account", "code": "BRIVA", "name": "BRI VA", "type": "direct", "active": true,
              "fee_customer": { "flat": 4250, "percent": 0 }, "icon_url": "https://tripay.co.id/briva.png" },
            { "group": "E-Wallets", "code": "QRIS", "name": "QRIS", "type": "direct", "active": true,
              "fee_customer": { "flat": 750, "percent": 0.7 }, "icon_url": "https://tripay.co.id/qris.png" },
            { "group": "Uncategorized", "code": "CUSTOM", "name": "Custom", "type": "direct", "active": true,
              "fee_customer": { "flat": 0, "percent": 0 } },
        ]}),
    );
    app.post("/admin/billing/channels/import")
        .acting_as(&admin)
        .form([("provider", "tripay")])
        .await
        .assert_session_has("flash.success", "billing.admin.channels_imported");
    let qris = PaymentChannel::first_where(PaymentChannel::code.eq("QRIS"))
        .await?
        .unwrap();
    assert_eq!(qris.group_name, "E-Wallet");
    let custom = PaymentChannel::first_where(PaymentChannel::code.eq("CUSTOM"))
        .await?
        .unwrap();
    assert_eq!(custom.group_name, "Other");
    app.get("/admin/billing/channels")
        .acting_as(&admin)
        .await
        .assert_see(r#"data-channel-row="QRIS""#);
    app.patch(format!("/admin/billing/channels/{}/toggle", qris.id))
        .acting_as(&admin)
        .form([("active", "false")])
        .await
        .assert_ok()
        .assert_see(r#"class="text-muted""#);
    assert!(!PaymentChannel::find(qris.id).await?.unwrap().is_active);
    app.delete(format!("/admin/billing/channels/{}", qris.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.success", "billing.admin.channel_deleted");
    assert!(PaymentChannel::find(qris.id).await?.is_none());
    for page in [
        "/admin/billing/channels/create",
        "/admin/billing/invoices",
        "/admin/billing/plans/create",
        "/admin/features/billing/settings",
    ] {
        app.get(page).acting_as(&admin).await.assert_ok();
    }
    let briva = PaymentChannel::first_where(PaymentChannel::code.eq("BRIVA"))
        .await?
        .unwrap();
    app.get(format!("/admin/billing/channels/{}/edit", briva.id))
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("BRI Virtual Account")
        .assert_see(r#"<select id="group" name="group""#)
        .assert_see(r#"value="Virtual Account" selected"#)
        .assert_see(r#"value="Crypto""#);
    app.patch(format!("/admin/billing/channels/{}", briva.id))
        .acting_as(&admin)
        .form([
            ("name", "BRI VA"),
            ("group", "Unknown group"),
            ("gateway", "tripay"),
            ("gateway_code", "BRIVA"),
        ])
        .await
        .assert_status(422)
        .assert_see(r#"id="group-error""#);
    app.patch(format!("/admin/billing/channels/{}", briva.id))
        .acting_as(&admin)
        .form([
            ("name", "BRI VA"),
            ("group", "Virtual Account"),
            ("gateway", "tripay"),
            ("gateway_code", "BRIVA"),
            ("fee_percent", "1,5"),
            ("min_amount", "10.000"),
            ("status", "active"),
        ])
        .await
        .assert_session_has("flash.success", "billing.admin.channel_saved");
    let briva = PaymentChannel::find(briva.id).await?.unwrap();
    assert_eq!((briva.fee_percent.as_str(), briva.min_amount), ("1.5", 10_000));
    app.get("/admin/features/billing/gateways/tripay")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("/api/webhooks/tripay");
    let unknown_group = db::table("payment_channels")
        .filter(col("id").eq(briva.id))
        .update(values! { group_name: "Unknown group" })
        .await;
    assert!(unknown_group.is_err());
    Ok(())
}

#[laravel::test]
async fn a_late_expiry_does_not_mask_a_payment(app: Application) -> laravel::Result<()> {
    let (owner, team, pro) = setup().await?;
    let invoice = billing::checkout(&owner, &team, pro.id, "monthly")
        .await?
        .unwrap()
        .unwrap();
    let event = |status: &str| {
        json!({ "reference": "REF-LATE", "merchant_ref": format!("{}-1", invoice.number),
                "status": status, "total_amount": invoice.amount, "fee_customer": 0 })
    };
    callback(&app, event("PAID")).await.assert_ok();
    callback(&app, event("EXPIRED")).await.assert_ok();

    let stored = Invoice::find(invoice.id).await?.unwrap();
    assert_eq!(stored.status, billing::PAID);
    assert_eq!(stored.gateway_status.as_deref(), Some("PAID"));
    Ok(())
}

async fn events_of(invoice: &Invoice) -> laravel::Result<Vec<String>> {
    Ok(PaymentEvent::query()
        .filter(PaymentEvent::invoice_id.eq(invoice.id))
        .order_by(PaymentEvent::id)
        .get()
        .await?
        .into_iter()
        .map(|event| format!("{}:{}", event.source, event.outcome))
        .collect())
}

#[laravel::test]
async fn gateway_outcomes_are_recorded_without_raw_payloads(app: Application) -> laravel::Result<()> {
    let (owner, team, pro) = setup().await?;
    let _http = client::fake().with("tripay.co.id/api-sandbox/transaction/create", transaction());
    let invoice = billing::checkout(&owner, &team, pro.id, "monthly")
        .await?
        .unwrap()
        .unwrap();
    billing::pay(&owner, &team, &invoice, "BRIVA").await?.unwrap();
    let paid = |total: u64| {
        json!({ "reference": "T0001REF1", "merchant_ref": format!("{}-1", invoice.number), "status": "PAID",
                "total_amount": total, "fee_customer": 4250 })
    };

    app.post("/api/webhooks/tripay")
        .header("X-Callback-Event", "payment_status")
        .header("X-Callback-Signature", "forged")
        .body("x".repeat(10_000))
        .await
        .assert_status(401);
    callback(&app, paid(1)).await.assert_status(422);
    callback(&app, paid(154_250)).await.assert_ok();
    callback(&app, paid(154_250)).await.assert_ok();

    assert_eq!(
        events_of(&invoice).await?,
        [
            "checkout:opened",
            "callback:amount",
            "callback:paid",
            "callback:repeated"
        ]
    );
    let forged = PaymentEvent::first_where(PaymentEvent::outcome.eq("signature"))
        .await?
        .unwrap();
    assert_eq!(forged.invoice_id, None);
    assert!(forged.ip.is_some());
    assert!(forged.payload.is_none());
    let paid_event = PaymentEvent::first_where(PaymentEvent::outcome.eq("paid"))
        .await?
        .unwrap();
    assert_eq!(
        (paid_event.reference.as_deref(), paid_event.total_amount),
        (Some("T0001REF1"), 154_250)
    );
    Ok(())
}

fn detail(status: &str) -> serde_json::Value {
    json!({ "success": true, "message": "", "data": {
        "reference": "T0001REF1", "merchant_ref": "", "status": status,
        "amount": 150_000, "fee_customer": 4250, "paid_at": 1_700_000_000,
    }})
}

#[laravel::test]
async fn the_heartbeat_catches_a_lost_callback(_app: Application) -> laravel::Result<()> {
    let (owner, team, pro) = setup().await?;
    let http = client::fake()
        .with("tripay.co.id/api-sandbox/transaction/create", transaction())
        .with("tripay.co.id/api-sandbox/transaction/detail*", detail("PAID"));
    let invoice = billing::checkout(&owner, &team, pro.id, "monthly")
        .await?
        .unwrap()
        .unwrap();
    billing::pay(&owner, &team, &invoice, "BRIVA").await?.unwrap();

    // A payment opened moments ago is left to its callback.
    assert_eq!(billing::run().await?.checked, 0);
    let opened: Timestamp = laravel::now().timestamp() - SignedDuration::from_mins(20);
    db::table("invoices")
        .filter(col("id").eq(invoice.id))
        .update(values! { updated_at: opened })
        .await?;
    assert_eq!(billing::run().await?.checked, 1);
    http.assert_sent(|request| request.url().contains("reference=T0001REF1"));

    let paid = Invoice::find(invoice.id).await?.unwrap();
    assert_eq!((paid.status.as_str(), paid.total_amount), ("paid", 154_250));
    assert_eq!(billing::status(&team).await?.state, billing::ACTIVE);
    assert_eq!(events_of(&invoice).await?, ["checkout:opened", "sync:paid"]);
    assert_eq!(billing::run().await?.checked, 0);
    Ok(())
}

#[laravel::test]
async fn admins_follow_an_invoice_and_settle_it(app: Application) -> laravel::Result<()> {
    let (owner, team, pro) = setup().await?;
    let admin = admin().await?;
    let _http = client::fake()
        .with("tripay.co.id/api-sandbox/transaction/create", transaction())
        .with("tripay.co.id/api-sandbox/transaction/detail*", detail("UNPAID"));
    let invoice = billing::checkout(&owner, &team, pro.id, "monthly")
        .await?
        .unwrap()
        .unwrap();
    billing::pay(&owner, &team, &invoice, "BRIVA").await?.unwrap();
    let page = format!("/admin/billing/invoices/{}", invoice.number);
    assert!(!invoice.number.contains('-'), "one double-click selects the number");

    app.get("/admin/billing/invoices")
        .acting_as(&admin)
        .await
        .assert_see(&format!(r#"href="{page}""#));
    // Links made before invoice URLs carried the number still open it.
    app.get(format!("/admin/billing/invoices/{}", invoice.id))
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see(&invoice.number);
    app.get(format!("/teams/{}/billing/invoices/{}", team.id, invoice.number))
        .acting_as(&owner)
        .await
        .assert_ok();
    app.get(format!("/teams/{}/billing/invoices/{}", team.id, invoice.id))
        .acting_as(&owner)
        .await
        .assert_ok();
    app.get(&page)
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("T0001REF1")
        .assert_see(r#"data-event="opened""#)
        .assert_see("data-sync")
        .assert_see("data-mark-paid");

    app.post(format!("{page}/sync"))
        .acting_as(&admin)
        .await
        .assert_redirect_to(&page)
        .assert_session_has("flash.success", "billing.admin.synced");
    assert_eq!(events_of(&invoice).await?, ["checkout:opened", "sync:pending"]);

    app.post(format!("{page}/payment"))
        .acting_as(&admin)
        .form([("reason", " ")])
        .await
        .assert_session_has("flash.error", "billing.admin.reason_required");
    app.post(format!("{page}/payment"))
        .acting_as(&admin)
        .form([("reason", "BCA transfer 12/12")])
        .await
        .assert_session_has("flash.success", "billing.admin.marked_paid");
    let paid = Invoice::find(invoice.id).await?.unwrap();
    assert_eq!(
        (paid.status.as_str(), paid.gateway.as_deref()),
        ("paid", Some(billing::MANUAL))
    );
    assert_eq!(billing::status(&team).await?.state, billing::ACTIVE);
    app.assert_database_has(
        "payment_events",
        json!({ "invoice_id": invoice.id, "source": "admin", "outcome": "paid", "message": "BCA transfer 12/12" }),
    )
    .await;
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.invoice_marked_paid", "subject_id": team.id }),
    )
    .await;

    // The gateway payment left open is paid too: a duplicate to refund.
    callback(
        &app,
        json!({ "reference": "T0001REF1", "merchant_ref": format!("{}-1", invoice.number), "status": "PAID",
                "total_amount": 154_250, "fee_customer": 4250 }),
    )
    .await
    .assert_ok();
    assert_eq!(
        events_of(&invoice).await?.last().map(String::as_str),
        Some("callback:duplicate")
    );
    app.post(format!("{page}/payment"))
        .acting_as(&admin)
        .form([("reason", "again")])
        .await
        .assert_session_has("flash.error", "billing.errors.invoice_closed");

    let renewal = billing::checkout(&owner, &team, pro.id, "yearly")
        .await?
        .unwrap()
        .unwrap();
    app.post(format!("/admin/billing/invoices/{}/sync", renewal.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.error", "billing.errors.invoice_closed");
    app.post(format!("/admin/billing/invoices/{}/cancel", renewal.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.success", "billing.admin.voided");
    assert_eq!(Invoice::find(renewal.id).await?.unwrap().status, billing::CANCELED);
    app.post(format!("/admin/billing/invoices/{}/cancel", renewal.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.error", "billing.errors.invoice_closed");
    Ok(())
}

#[laravel::test]
async fn admins_mark_many_invoices_paid_by_hand(_app: Application) -> laravel::Result<()> {
    let (_owner, team, pro) = setup().await?;
    for (number, kind) in [("INV-202612-0901", "new"), ("INV-202612-0902", "renewal")] {
        let invoice = create!(Invoice {
            number: number,
            team_id: Some(team.id),
            plan_id: pro.id,
            plan_name: "Pro",
            period: "monthly",
            kind: kind,
            status: "unpaid",
            amount: 150_000u64
        })
        .await?;
        assert_eq!(billing::mark_paid_by_hand(&invoice, "bank transfer").await?, Ok("paid"));
        let paid = Invoice::find(invoice.id).await?.unwrap();
        assert_eq!(paid.gateway_reference, Some(format!("manual:{number}")));
    }
    Ok(())
}

#[laravel::test]
async fn a_retry_recovers_the_original_gateway_attempt(_app: Application) -> laravel::Result<()> {
    let (owner, team, plan) = setup().await?;
    let invoice = billing::checkout(&owner, &team, plan.id, "monthly")
        .await?
        .unwrap()
        .unwrap();
    let merchant_ref = format!("{}-1", invoice.number);
    let http = client::fake()
        .with("tripay.co.id/api-sandbox/transaction/create", 502)
        .with(
            "tripay.co.id/api-sandbox/merchant/transactions*",
            json!({
                "success": true, "data": [{ "merchant_ref": merchant_ref, "reference": "RECOVERED",
                    "status": "UNPAID", "fee_customer": 4250, "pay_code": "1234567890" }]
            }),
        );
    assert!(billing::pay(&owner, &team, &invoice, "BRIVA").await?.is_err());
    let pending = Invoice::find_or_fail(invoice.id).await?;
    assert_eq!(pending.pending_payment_gateway.as_deref(), Some("tripay"));
    billing::pay(&owner, &team, &pending, "BRIVA").await?.unwrap();
    let recovered = Invoice::find_or_fail(invoice.id).await?;
    assert_eq!(recovered.gateway_reference.as_deref(), Some("RECOVERED"));
    assert_eq!(recovered.attempts, 1);
    assert!(recovered.pending_payment_gateway.is_none());
    http.assert_sent_count(2);
    Ok(())
}

fn paid(invoice: &Invoice) -> serde_json::Value {
    json!({ "reference": format!("REF-{}", invoice.id), "merchant_ref": format!("{}-1", invoice.number),
            "status": "PAID", "total_amount": invoice.amount, "fee_customer": 0 })
}

#[laravel::test]
async fn a_deleted_team_leaves_its_invoices_as_the_record(app: Application) -> laravel::Result<()> {
    let (owner, team, pro) = setup().await?;
    let invoice = billing::checkout(&owner, &team, pro.id, "monthly")
        .await?
        .unwrap()
        .unwrap();
    let url = format!("/teams/{}", team.id);

    app.delete(&url)
        .acting_as(&owner)
        .await
        .assert_session_has("flash.error", "team.open_payment");
    app.assert_database_has("teams", json!({ "id": team.id })).await;

    callback(&app, paid(&invoice)).await.assert_ok();
    app.delete(&url)
        .acting_as(&owner)
        .await
        .assert_redirect_to("/dashboard");

    app.assert_database_missing("teams", json!({ "id": team.id })).await;
    let kept = Invoice::find_or_fail(invoice.id).await?;
    assert_eq!(
        (kept.team_id, kept.team_name.as_deref(), kept.status.as_str()),
        (None, Some("Acme"), billing::PAID)
    );
    assert_eq!(events_of(&invoice).await?, ["callback:paid"]);
    Ok(())
}

#[laravel::test]
async fn a_payment_landing_after_its_team_is_gone_is_flagged_for_refund(app: Application) -> laravel::Result<()> {
    let (owner, team, pro) = setup().await?;
    let invoice = billing::checkout(&owner, &team, pro.id, "monthly")
        .await?
        .unwrap()
        .unwrap();
    db::table("invoices")
        .filter(col("id").eq(invoice.id))
        .update(values! { status: billing::CANCELED })
        .await?;
    team::delete_team(&owner, team).await?.unwrap();

    callback(&app, paid(&invoice)).await.assert_ok();

    let kept = Invoice::find_or_fail(invoice.id).await?;
    assert_eq!((kept.team_id, kept.status.as_str()), (None, billing::CANCELED));
    assert_eq!(events_of(&invoice).await?, ["callback:orphaned"]);
    Ok(())
}
