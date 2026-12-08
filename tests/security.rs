use app::services::settings;
use laravel::http::client;
use laravel::mail::{self, Message};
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
async fn the_login_form_has_no_challenge_while_turnstile_is_off(app: Application) {
    let mail = mail::fake();
    app.get("/login").await.assert_dont_see("data-turnstile=");

    app.post("/login/magic-link")
        .form([("email", "member@example.com")])
        .await
        .assert_session_has("login.sent", "auth.magic_link_sent");
    assert_eq!(mail.queued::<Message>().len(), 1);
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
