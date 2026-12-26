use app::models::{Admin, MailSuppression, User};
use app::services::auth;
use laravel::mail::{self, Message};
use laravel::model::create;
use laravel::testing::prelude::*;

fn app_with_bot_checks() -> Application {
    app::testing::configure().with_env("HTTP_BOT_CHECKS", "true").create()
}

#[laravel::test]
async fn a_filled_honeypot_gets_the_usual_answer_but_no_mail(app: Application) {
    let mail = mail::fake();

    app.post("/login/magic-link")
        .form([("email", "bot@example.com"), ("contact_fax", "spam")])
        .await
        .assert_redirect_to("/login")
        .assert_session_has("login.sent", "auth.magic_link_sent");

    mail.assert_nothing_sent();
    app.assert_database_empty("auth_tokens").await;
}

#[laravel::test]
async fn the_register_form_has_the_same_honeypot(app: Application) {
    let mail = mail::fake();

    app.post("/register")
        .form([
            ("name", "Bot"),
            ("email", "bot@example.com"),
            ("terms", "1"),
            ("contact_fax", "spam"),
        ])
        .await
        .assert_redirect_to("/register")
        .assert_session_has("register.sent", "auth.magic_link_sent");

    mail.assert_nothing_sent();
    app.assert_database_empty("auth_tokens").await;
}

#[laravel::test(app = app_with_bot_checks)]
async fn an_instant_post_is_refused(app: Application) {
    let mail = mail::fake();
    let form = app.get("/login").await;

    app.post("/login/magic-link")
        .with_cookies_from(&form)
        .form([("email", "fast@example.com")])
        .await
        .assert_redirect_to("/login")
        .assert_session_has("flash.error", "auth.login.too_fast");

    mail.assert_nothing_sent();
}

#[laravel::test(app = app_with_bot_checks)]
async fn a_post_after_a_human_pause_is_accepted(app: Application) -> laravel::Result<()> {
    create!(User {
        email: "human@example.com"
    })
    .await?;
    let mail = mail::fake();
    // No real DNS in tests (example.com publishes a null MX).
    laravel::cache::put("mx:example.com", &true, 1.hours()).await?;
    let form = app.get("/login").await;
    app.travel(5.seconds());

    // The browser always posts the blank honeypot.
    app.post("/login/magic-link")
        .with_cookies_from(&form)
        .form([("email", "human@example.com"), ("contact_fax", "")])
        .await
        .assert_session_has("login.sent", "auth.magic_link_sent");

    mail.assert_queued::<Message>();
    Ok(())
}

#[laravel::test]
async fn an_address_is_throttled_after_five_links_in_ten_minutes(app: Application) {
    let _mail = mail::fake();
    for _ in 0..5 {
        app.post("/login/magic-link")
            .form([("email", "flood@example.com")])
            .await
            .assert_redirect_to("/login");
    }

    app.post("/login/magic-link")
        .form([("email", "flood@example.com")])
        .await
        .assert_status(429);
}

#[laravel::test]
async fn an_ipv6_network_shares_one_rate_limit(app: Application) {
    app::services::settings::update(&[("login.limit_ip_10m".into(), "1".into())])
        .await
        .unwrap()
        .ok();
    let _mail = mail::fake();
    for (email, ip, limited) in [
        ("a@example.com", "2001:db8:0:1::1", false),
        ("b@example.com", "2001:db8:0:1:ffff::2", true),
        ("c@example.com", "2001:db8:0:2::1", false),
    ] {
        let response = app
            .post("/login/magic-link")
            .with_ip(ip.parse::<std::net::IpAddr>().unwrap())
            .form([("email", email)])
            .await;
        assert_eq!(response.status().as_u16() == 429, limited, "{ip}");
    }
}

#[laravel::test]
async fn suppressed_addresses_get_no_mail(app: Application) -> laravel::Result<()> {
    create!(MailSuppression {
        email: "bounced@example.com",
        reason: "bounce"
    })
    .await?;
    let mail = mail::fake();

    app.post("/login/magic-link")
        .form([("email", "bounced@example.com")])
        .await
        .assert_session_has("login.sent", "auth.magic_link_sent");

    mail.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn closed_signups_refuse_unknown_addresses(app: Application) -> laravel::Result<()> {
    create!(app::models::Setting {
        key: "auth.signup_enabled",
        value: json!("false"),
        group: "access"
    })
    .await?;
    let mail = mail::fake();
    app.get("/register")
        .await
        .assert_redirect_to("/login")
        .assert_session_has("flash.error", "auth.signup_disabled");
    app.post("/login/magic-link")
        .form([("email", "stranger@example.com")])
        .await
        .assert_session_has("login.sent", "auth.magic_link_sent");
    assert_eq!(
        mail.queued::<Message>().len(),
        0,
        "no register hint while signups are closed"
    );

    // A link mailed before signups closed no longer makes the account.
    let raw = auth::request_signup_link("stranger@example.com", "Stranger").await?;
    app.post(format!("/login/magic/{raw}"))
        .await
        .assert_redirect_to("/login")
        .assert_session_has("flash.error", "auth.signup_disabled")
        .assert_guest();
    app.assert_database_missing("users", json!({ "email": "stranger@example.com" }))
        .await;
    Ok(())
}

#[laravel::test(app = app_with_bot_checks)]
async fn a_domain_known_not_to_take_mail_gets_no_link(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    laravel::cache::put("mx:no-mail.example", &false, 1.hours()).await?;
    let form = app.get("/login").await;
    app.travel(5.seconds());

    let refused = app
        .post("/login/magic-link")
        .with_cookies_from(&form)
        .form([("email", "someone@no-mail.example")])
        .await;
    refused.assert_redirect_to("/login");
    app.get("/login")
        .with_cookies_from(&refused)
        .await
        .assert_see("This email domain cannot receive mail");

    mail.assert_nothing_sent();
    app.assert_database_empty("auth_tokens").await;
    Ok(())
}

#[laravel::test]
async fn reaching_the_daily_cap_is_logged_once(app: Application) -> laravel::Result<()> {
    app::services::settings::update(&[("login.daily_cap".into(), "1".into())])
        .await?
        .ok();
    let mail = mail::fake();
    for email in ["a@example.com", "b@example.com", "c@example.com"] {
        create!(User { email: email }).await?;
        app.post("/login/magic-link")
            .form([("email", email)])
            .await
            .assert_session_has("login.sent", "auth.magic_link_sent");
    }
    assert_eq!(mail.queued::<Message>().len(), 1);
    let logged = app::models::ActivityLog::query()
        .filter(app::models::ActivityLog::action.eq("auth.login_mail_cap_reached"))
        .count()
        .await?;
    assert_eq!(logged, 1);
    Ok(())
}

fn app_with_database_queue() -> Application {
    app::testing::configure()
        .with_env("QUEUE_CONNECTION", "database")
        .create()
}

#[laravel::test(app = app_with_database_queue)]
async fn login_mail_waits_in_the_jobs_table_for_a_worker(app: Application) -> laravel::Result<()> {
    create!(User {
        email: "queued@example.com"
    })
    .await?;
    app.post("/login/magic-link")
        .form([("email", "queued@example.com")])
        .await
        .assert_session_has("login.sent", "auth.magic_link_sent");
    let waiting = laravel::db::table("jobs").count().await?;
    assert_eq!(waiting, 1, "the mail is queued, not sent inline");
    Ok(())
}

#[laravel::test]
async fn signup_traffic_does_not_spend_the_login_budget_or_rate_limit(app: Application) -> laravel::Result<()> {
    app::services::settings::update(&[
        ("login.daily_cap".into(), "1".into()),
        ("login.signup_daily_cap".into(), "1".into()),
        ("login.limit_ip_day".into(), "2".into()),
    ])
    .await?
    .ok();
    create!(User {
        email: "member@example.com"
    })
    .await?;
    let mail = mail::fake();

    app.post("/register")
        .form([("name", "New member"), ("email", "new@example.com"), ("terms", "1")])
        .await
        .assert_session_has("register.sent", "auth.magic_link_sent");
    app.post("/register")
        .form([("name", "Member"), ("email", "member@example.com"), ("terms", "1")])
        .await
        .assert_session_has("flash.error", "auth.register.daily_cap");
    app.post("/register")
        .form([("name", "Blocked"), ("email", "blocked@example.com"), ("terms", "1")])
        .await
        .assert_status(429);

    app.post("/login/magic-link")
        .form([("email", "unknown@example.com")])
        .await
        .assert_session_has("login.sent", "auth.magic_link_sent");
    app.post("/login/magic-link")
        .form([("email", "member@example.com")])
        .await
        .assert_session_has("login.sent", "auth.magic_link_sent");

    assert_eq!(mail.queued::<Message>().len(), 2);
    mail.assert_queued_where::<Message>(|message| message.has_to("member@example.com"));
    app.assert_database_has("activity_logs", json!({ "action": "auth.signup_mail_cap_reached" }))
        .await;
    let admin = create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await?;
    app.get("/admin/dashboard")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("data-signup-cap")
        .assert_dont_see("data-login-cap");
    Ok(())
}

#[laravel::test]
async fn posts_refused_before_any_mail_still_spend_the_address_buckets(app: Application) {
    let _mail = mail::fake();
    for _ in 0..5 {
        app.post("/login/magic-link")
            .form([("email", " Trap@Example.com"), ("contact_fax", "spam")])
            .await
            .assert_redirect_to("/login");
    }

    app.post("/login/magic-link")
        .form([("email", "trap@example.com")])
        .await
        .assert_status(429);
}
