use app::models::User;
use app::services::settings;
use laravel::http::client;
use laravel::mail::{self, Message};
use laravel::model::create;
use laravel::testing::prelude::*;

const SITEVERIFY: &str = "challenges.cloudflare.com/turnstile/v0/siteverify";

async fn turn_on_turnstile() -> laravel::Result<()> {
    settings::update(&[
        ("features.turnstile".into(), "true".into()),
        ("turnstile.site_key".into(), "site-key-1".into()),
        ("turnstile.secret_key".into(), "secret-1".into()),
    ])
    .await?
    .ok();
    Ok(())
}

#[laravel::test]
async fn pages_carry_the_hardening_headers(app: Application) {
    let page = app.get("/login").await;
    page.assert_ok()
        .assert_header("x-frame-options", "DENY")
        .assert_header("x-content-type-options", "nosniff")
        .assert_header("referrer-policy", "same-origin");

    let policy = page.header("content-security-policy").unwrap_or_default().to_string();
    assert!(policy.contains("frame-ancestors 'none'"), "{policy}");
    assert!(policy.contains("object-src 'none'"), "{policy}");

    let nonce = policy
        .split("'nonce-")
        .nth(1)
        .and_then(|rest| rest.split('\'').next())
        .expect("a script nonce");
    page.assert_see(&format!("<script nonce=\"{nonce}\">"));
}

#[laravel::test]
async fn the_login_form_has_no_challenge_while_turnstile_is_off(app: Application) -> laravel::Result<()> {
    create!(User {
        email: "member@example.com"
    })
    .await?;
    let mail = mail::fake();
    app.get("/login").await.assert_dont_see("data-turnstile=");

    app.post("/login/magic-link")
        .form([("email", "member@example.com")])
        .await
        .assert_session_has("login.sent", "auth.magic_link_sent");
    assert_eq!(mail.queued::<Message>().len(), 1);
    Ok(())
}

#[laravel::test]
async fn a_post_without_the_challenge_token_is_refused(app: Application) -> laravel::Result<()> {
    turn_on_turnstile().await?;
    let mail = mail::fake();
    let http = client::fake();

    app.get("/login").await.assert_see("data-turnstile=\"site-key-1\"");
    app.post("/login/magic-link")
        .form([("email", "member@example.com")])
        .await
        .assert_redirect_to("/login")
        .assert_session_has("flash.error", "auth.turnstile.failed");

    http.assert_nothing_sent();
    mail.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn a_solved_challenge_lets_the_link_out(app: Application) -> laravel::Result<()> {
    turn_on_turnstile().await?;
    create!(User {
        email: "member@example.com"
    })
    .await?;
    let mail = mail::fake();
    let http = client::fake().with(SITEVERIFY, json!({ "success": true }));

    app.post("/login/magic-link")
        .form([("email", "member@example.com"), ("cf-turnstile-response", "token-1")])
        .await
        .assert_session_has("login.sent", "auth.magic_link_sent");

    http.assert_sent(|request| {
        request.url().contains(SITEVERIFY)
            && request.data()["secret"] == "secret-1"
            && request.data()["response"] == "token-1"
    });
    assert_eq!(mail.queued::<Message>().len(), 1);
    Ok(())
}

#[laravel::test]
async fn a_rejected_challenge_is_refused(app: Application) -> laravel::Result<()> {
    turn_on_turnstile().await?;
    let mail = mail::fake();
    let _http = client::fake().with(
        SITEVERIFY,
        json!({ "success": false, "error-codes": ["invalid-input-response"] }),
    );

    app.post("/login/magic-link")
        .form([("email", "member@example.com"), ("cf-turnstile-response", "forged")])
        .await
        .assert_session_has("flash.error", "auth.turnstile.failed");
    mail.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn a_wrong_secret_reads_as_unavailable_not_as_the_visitors_fault(app: Application) -> laravel::Result<()> {
    turn_on_turnstile().await?;
    let mail = mail::fake();
    let _http = client::fake().with(
        SITEVERIFY,
        json!({ "success": false, "error-codes": ["invalid-input-secret"] }),
    );

    app.post("/login/magic-link")
        .form([("email", "member@example.com"), ("cf-turnstile-response", "token-1")])
        .await
        .assert_session_has("flash.error", "auth.turnstile.unavailable");
    mail.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn readiness_checks_the_database(app: Application) {
    app.get("/ready")
        .await
        .assert_ok()
        .assert_json_path("status", "ok")
        .assert_json_path("database", "ok");
}

#[laravel::test]
async fn error_pages_keep_the_signed_in_shell(app: Application) -> laravel::Result<()> {
    use laravel::model::create;
    let user = create!(app::models::User {
        name: "Taylor",
        email: "err@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    let admin = create!(app::models::Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await?;

    app.get("/teams/999/dashboard")
        .acting_as(&user)
        .await
        .assert_status(403)
        .assert_see("main-sidebar")
        .assert_see(r#"data-error="403""#)
        .assert_see(r#"href="/dashboard" class="btn btn-primary""#);
    app.get("/admin/teams/999")
        .acting_as(&admin)
        .await
        .assert_status(404)
        .assert_see("main-sidebar")
        .assert_see(r#"href="/admin/dashboard" class="btn btn-primary""#);
    app.get("/no-such-page")
        .await
        .assert_status(404)
        .assert_dont_see("main-sidebar")
        .assert_see(r#"href="/" class="btn btn-primary""#);
    Ok(())
}

#[laravel::test]
async fn pages_name_their_timezone(app: Application) -> laravel::Result<()> {
    use laravel::model::create;
    let user = create!(app::models::User {
        name: "Taylor",
        email: "tz@example.com",
        locale: "en",
        timezone: "Asia/Jakarta",
        terms_accepted_at: laravel::now()
    })
    .await?;
    app.get("/settings/profile")
        .acting_as(&user)
        .await
        .assert_see(r#"data-timezone="Asia/Jakarta""#)
        .assert_see("Asia/Jakarta (UTC+07:00)");
    Ok(())
}

#[laravel::test]
async fn a_locked_locale_wins_in_mail(_app: Application) -> laravel::Result<()> {
    settings::update(&[
        ("app.default_locale".into(), "id".into()),
        ("app.lock_locale".into(), "true".into()),
    ])
    .await?
    .ok();
    let mail = mail::fake();
    app::services::mail::send("account.deleted", "en", "x@example.com", &[]).await?;
    let queued = mail.queued::<Message>();
    let name = settings::Settings::load().await?.string("app.name");
    let indonesian = app::services::mail::render("account.deleted", "id", &name, &[])?.0;
    let english = app::services::mail::render("account.deleted", "en", &name, &[])?.0;
    assert_ne!(indonesian, english);
    assert_eq!(queued[0].subject(), indonesian.as_str());
    Ok(())
}

#[laravel::test]
async fn ui_assets_are_cached_by_version(app: Application) {
    app.get("/ui/vendor/htmx-2.0.11.min.js")
        .await
        .assert_ok()
        .assert_header("Cache-Control", "public, max-age=31536000, immutable");
    app.get("/ui/app.js?v=abc")
        .await
        .assert_header("Cache-Control", "public, max-age=31536000, immutable");
    app.get("/ui/app.js").await.assert_header("Cache-Control", "no-cache");
}

#[laravel::test]
async fn pages_are_compressed_for_browsers_that_ask(app: Application) {
    app.get("/login")
        .header("Accept-Encoding", "gzip")
        .await
        .assert_ok()
        .assert_header("Content-Encoding", "gzip");
}

#[laravel::test]
async fn control_characters_in_input_are_refused(app: Application) {
    app.get("/login?q=a%00b").await.assert_status(400);
    app.post("/login/magic-link")
        .form([("email", "a\u{0}@example.com")])
        .await
        .assert_status(400);
    app.get("/login?q=caf%C3%A9%20%F0%9F%99%82%0Aok").await.assert_ok();
}

#[laravel::test]
async fn a_failed_form_never_bounces_off_the_site(app: Application) -> laravel::Result<()> {
    use laravel::model::create;
    let user = create!(app::models::User {
        name: "Taylor",
        email: "back@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    let response = app
        .patch("/settings/profile")
        .acting_as(&user)
        .header("Referer", "https://evil.example/phish")
        .form([("name", ""), ("locale", "xx")])
        .await;
    let location = response.header("location").unwrap_or_default().to_string();
    assert!(!location.contains("evil.example"), "redirected to {location}");
    Ok(())
}

fn app_behind_cloudflare() -> Application {
    app::testing::configure()
        .with_env("HTTP_PROXY_HEADER", "CF-Connecting-IP")
        .with_env("HTTP_TRUSTED_PROXIES", "10.0.0.0/8")
        .create()
}

#[laravel::test(app = app_behind_cloudflare)]
async fn a_trusted_proxy_names_the_client_in_its_header(app: Application) -> laravel::Result<()> {
    use laravel::model::create;
    create!(app::models::User {
        name: "Taylor",
        email: "cf@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    for (peer, expected) in [([10, 0, 0, 1], "203.0.113.9"), ([198, 51, 100, 7], "198.51.100.7")] {
        let link = app::services::auth::request_magic_link("cf@example.com").await?;
        app.post(format!("/login/magic/{link}"))
            .with_ip(peer)
            .header("CF-Connecting-IP", "203.0.113.9")
            .await;
        app.assert_database_has("activity_logs", json!({ "action": "auth.login", "ip": expected }))
            .await;
    }
    Ok(())
}

#[laravel::test]
async fn probes_and_cookieless_legal_reads_start_no_session(app: Application) {
    let cookie = laravel::config().session.cookie.clone();
    app.get("/ready").await.assert_ok().assert_cookie_missing(&cookie);
    app.get("/terms")
        .await
        .assert_ok()
        .assert_see("Terms of Service")
        .assert_cookie_missing(&cookie);
    app.get("/login").await.assert_cookie_present(&cookie);
}

#[laravel::test]
async fn invalid_utf8_in_input_is_refused(app: Application) {
    app.get("/login?q=%FF").await.assert_status(400);
    app.post("/login/magic-link")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body("email=a%FF%40example.com")
        .await
        .assert_status(400);
    // The replacement character itself is ordinary text.
    app.get("/login?q=%EF%BF%BD").await.assert_ok();
}

fn app_trusting_any_proxy() -> Application {
    app::testing::configure()
        .with_env("HTTP_PROXY_HEADER", "CF-Connecting-IP")
        .with_env("HTTP_TRUSTED_PROXIES", "*")
        .create()
}

#[laravel::test(app = app_trusting_any_proxy)]
async fn a_wildcard_trusts_no_proxy(app: Application) -> laravel::Result<()> {
    use laravel::model::create;
    create!(app::models::User {
        name: "Taylor",
        email: "wild@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    let link = app::services::auth::request_magic_link("wild@example.com").await?;
    app.post(format!("/login/magic/{link}"))
        .with_ip([198, 51, 100, 7])
        .header("CF-Connecting-IP", "203.0.113.9")
        .await;
    app.assert_database_has("activity_logs", json!({ "action": "auth.login", "ip": "198.51.100.7" }))
        .await;
    Ok(())
}

#[laravel::test]
async fn the_api_answers_no_cross_origin_request(app: Application) {
    app.get("/api/v1/team")
        .header("Origin", "https://elsewhere.example")
        .await
        .assert_header_missing("access-control-allow-origin");
}

#[laravel::test]
async fn an_expired_form_goes_back_with_a_notice(app: Application) {
    // A cross-site request must carry the CSRF token, which these lack.
    app.post("/login/magic-link")
        .header("Sec-Fetch-Site", "cross-site")
        .header(
            "Referer",
            format!("{}/login", laravel::config().app.url.trim_end_matches('/')),
        )
        .form([("email", "a@example.com")])
        .await
        .assert_redirect_to("/login")
        .assert_session_has("flash.error", "ui.errors.expired");
    app.post("/login/magic-link")
        .header("Sec-Fetch-Site", "cross-site")
        .header("HX-Request", "true")
        .form([("email", "a@example.com")])
        .await
        .assert_status(403)
        .assert_header("X-CSRF-Error", "token-mismatch");
}

#[laravel::test]
async fn unknown_api_addresses_and_methods_answer_in_json(app: Application) {
    app.get("/api/missing")
        .await
        .assert_status(404)
        .assert_header("content-type", "application/json");
    app.post("/login/missing-page").await.assert_status(404);
}
