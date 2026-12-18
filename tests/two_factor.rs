use app::models::{ActivityLog, Admin, Passkey, User};
use app::services::two_factor::{self, Account};
use app::services::{admin_auth, auth, settings};
use laravel::model::create;
use laravel::testing::prelude::*;

async fn switch(key: &str, on: bool) -> laravel::Result<()> {
    settings::update(&[(key.into(), on.to_string())]).await?.ok();
    Ok(())
}

async fn member(email: &str) -> laravel::Result<User> {
    create!(User {
        name: "Taylor",
        email: email,
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await
}

/// Arms 2FA on the account; returns the secret and the recovery codes.
async fn arm(mut account: Account) -> laravel::Result<(String, Vec<String>)> {
    let setup = two_factor::setup(&mut account).await?.unwrap();
    let previous = laravel::now().timestamp().as_second() - 30;
    let code = two_factor::code_at(&setup.secret, previous).unwrap();
    let codes = two_factor::confirm(&mut account, &code).await?.unwrap();
    Ok((setup.secret, codes))
}

fn current(secret: &str) -> String {
    two_factor::code_at(secret, laravel::now().timestamp().as_second()).unwrap()
}

#[laravel::test]
async fn an_armed_member_passes_the_code_before_the_session_starts(app: Application) -> laravel::Result<()> {
    let user = member("taylor@example.com").await?;
    let (secret, _) = arm(Account::User(user)).await?;

    let raw = auth::request_magic_link("taylor@example.com").await?;
    let login = app.post(format!("/login/magic/{raw}")).await;
    login.assert_redirect_to("/login/2fa").assert_guest();

    app.get("/login/2fa")
        .with_cookies_from(&login)
        .await
        .assert_ok()
        .assert_see("name=\"use_recovery\"")
        .assert_dont_see("data-passkey-login");

    let wrong = app
        .post("/login/2fa")
        .with_cookies_from(&login)
        .form([("code", "000000")])
        .await;
    wrong
        .assert_redirect_to("/login/2fa")
        .assert_session_has("flash.error", "auth.two_factor.invalid_code");

    app.post("/login/2fa")
        .with_cookies_from(&wrong)
        .form([("code", current(&secret).as_str())])
        .await
        .assert_redirect_to("/dashboard")
        .assert_authenticated();
    app.assert_database_has("activity_logs", json!({ "action": "auth.login" }))
        .await;
    Ok(())
}

#[laravel::test]
async fn a_code_cannot_be_replayed(app: Application) -> laravel::Result<()> {
    let user = member("replay@example.com").await?;
    let (secret, _) = arm(Account::User(user.clone())).await?;
    let code = current(&secret);
    let account = Account::User(User::find(user.id).await?.unwrap());

    assert!(two_factor::verify(&account, &code).await?.is_ok());
    assert!(two_factor::verify(&account, &code).await?.is_err());
    let _ = app;
    Ok(())
}

#[laravel::test]
async fn five_wrong_answers_burn_the_challenge(app: Application) -> laravel::Result<()> {
    let user = member("burn@example.com").await?;
    arm(Account::User(user.clone())).await?;
    let raw = auth::request_magic_link("burn@example.com").await?;
    let mut last = app.post(format!("/login/magic/{raw}")).await;

    for _ in 0..4 {
        last = app
            .post("/login/2fa")
            .with_cookies_from(&last)
            .form([("code", "000000")])
            .await;
        last.assert_redirect_to("/login/2fa");
    }
    app.post("/login/2fa")
        .with_cookies_from(&last)
        .form([("code", "000000")])
        .await
        .assert_session_has("flash.error", "auth.two_factor.too_many_attempts");
    let failed = json!({ "action": "auth.2fa_failed", "actor_type": "user", "actor_id": user.id, "ip": "127.0.0.1" });
    app.assert_database_has("activity_logs", failed).await;
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "auth.2fa_locked", "actor_type": "user", "actor_id": user.id }),
    )
    .await;
    assert_eq!(
        ActivityLog::query()
            .filter(ActivityLog::action.eq("auth.2fa_failed"))
            .count()
            .await?,
        5
    );
    Ok(())
}

#[laravel::test]
async fn a_recovery_code_works_once(app: Application) -> laravel::Result<()> {
    let user = member("rescue@example.com").await?;
    let (_, codes) = arm(Account::User(user)).await?;

    let raw = auth::request_magic_link("rescue@example.com").await?;
    let login = app.post(format!("/login/magic/{raw}")).await;
    app.post("/login/2fa")
        .with_cookies_from(&login)
        .form([("code", codes[0].to_uppercase().as_str()), ("use_recovery", "1")])
        .await
        .assert_redirect_to("/dashboard");

    let raw = auth::request_magic_link("rescue@example.com").await?;
    let again = app.post(format!("/login/magic/{raw}")).await;
    app.post("/login/2fa")
        .with_cookies_from(&again)
        .form([("code", codes[0].as_str()), ("use_recovery", "1")])
        .await
        .assert_redirect_to("/login/2fa");
    Ok(())
}

#[laravel::test]
async fn a_member_arms_and_disarms_two_factor(app: Application) -> laravel::Result<()> {
    let user = member("arm@example.com").await?;

    switch("security.two_factor_enabled", false).await?;
    app.get("/settings/two-factor")
        .acting_as(&user)
        .await
        .assert_not_found();
    switch("security.two_factor_enabled", true).await?;
    app.get("/settings/two-factor")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_see("data-two-factor=\"off\"");

    let started = app.post("/settings/two-factor/enable").acting_as(&user).await;
    started.assert_redirect_to("/settings/two-factor");
    let user = User::find(user.id).await?.unwrap();
    let secret = user.totp_secret.as_ref().unwrap().to_string();
    assert!(user.totp_confirmed_at.is_none());

    app.post("/settings/two-factor/enable")
        .acting_as(&user)
        .form([("code", current(&secret).as_str())])
        .await
        .assert_redirect_to("/settings/two-factor")
        .assert_session_has("flash.success", "settings.two_factor.enabled");
    app.assert_database_has("activity_logs", json!({ "action": "2fa.enabled" }))
        .await;
    let user = User::find(user.id).await?.unwrap();
    assert!(user.totp_confirmed_at.is_some());
    assert_eq!(user.recovery_codes.as_ref().unwrap().0.len(), 8);

    app.post("/settings/two-factor/disable")
        .acting_as(&user)
        .form([("code", "123")])
        .await
        .assert_session_has("flash.error", "auth.two_factor.invalid_code");

    let next = laravel::now().timestamp().as_second() + 30;
    app.post("/settings/two-factor/disable")
        .acting_as(&user)
        .form([("code", two_factor::code_at(&secret, next).unwrap().as_str())])
        .await
        .assert_session_has("flash.success", "settings.two_factor.disabled");
    let user = User::find(user.id).await?.unwrap();
    assert!(user.totp_confirmed_at.is_none() && user.totp_secret.is_none());
    app.assert_database_has(
        "notifications",
        json!({ "user_id": user.id, "type": "security.2fa_disabled" }),
    )
    .await;
    Ok(())
}

#[laravel::test]
async fn an_impersonating_admin_cannot_change_the_factors(app: Application) -> laravel::Result<()> {
    switch("security.two_factor_enabled", true).await?;
    let user = member("viewed@example.com").await?;
    let admin = create!(Admin {
        email: "impersonator@example.com"
    })
    .await?;

    app.post("/settings/two-factor/enable")
        .acting_as(&user)
        .with_session(json!({ admin_auth::IMPERSONATOR_KEY: admin.id }))
        .await
        .assert_redirect_to("/settings/two-factor")
        .assert_session_has("flash.error", "settings.two_factor.impersonating");
    assert!(User::find(user.id).await?.unwrap().totp_secret.is_none());
    Ok(())
}

#[laravel::test]
async fn an_armed_admin_passes_the_challenge_too(app: Application) -> laravel::Result<()> {
    let admin = create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en"
    })
    .await?;
    let (secret, _) = arm(Account::Admin(admin.clone())).await?;

    let (_, raw) = admin_auth::request_magic_link("root@example.com").await?.unwrap();
    let login = app.post(format!("/admin/login/magic/{raw}")).await;
    login.assert_redirect_to("/login/2fa");
    app.post("/login/2fa/passkey")
        .with_cookies_from(&login)
        .form([("credential", "{}")])
        .await
        .assert_ok();
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "auth.2fa_failed", "actor_type": "admin", "actor_id": admin.id }),
    )
    .await;
    app.get("/admin/dashboard")
        .with_cookies_from(&login)
        .await
        .assert_redirect_to("/admin/login");

    let passed = app
        .post("/login/2fa")
        .with_cookies_from(&login)
        .form([("code", current(&secret).as_str())])
        .await;
    passed.assert_redirect_to("/admin/dashboard");
    app.get("/admin/dashboard").with_cookies_from(&passed).await.assert_ok();
    Ok(())
}

#[laravel::test]
async fn admins_without_two_factor_are_held_on_its_page_when_required(app: Application) -> laravel::Result<()> {
    let admin = create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en"
    })
    .await?;
    // Optional out of the box.
    app.get("/admin/dashboard").acting_as(&admin).await.assert_ok();

    switch("security.require_admin_2fa", true).await?;
    app.get("/admin/dashboard")
        .acting_as(&admin)
        .await
        .assert_redirect_to("/admin/settings/two-factor")
        .assert_session_has("flash.error", "admin.two_factor.required");
    app.get("/admin/settings/two-factor")
        .acting_as(&admin)
        .await
        .assert_ok();
    Ok(())
}

#[laravel::test]
async fn disarming_removes_the_passkeys(app: Application) -> laravel::Result<()> {
    let user = member("keys@example.com").await?;
    let (_, codes) = arm(Account::User(user.clone())).await?;
    create!(Passkey {
        user_id: Some(user.id),
        name: "Laptop",
        credential_id: "abc",
        credential: "{}"
    })
    .await?;
    let mut account = Account::User(User::find(user.id).await?.unwrap());

    assert!(two_factor::disable(&mut account, &codes[1]).await?.is_ok());
    app.assert_database_missing("passkeys", json!({ "credential_id": "abc" }))
        .await;
    Ok(())
}

#[laravel::test]
async fn an_armed_member_confirms_an_email_change_with_a_code(app: Application) -> laravel::Result<()> {
    let user = member("move@example.com").await?;
    let (secret, _) = arm(Account::User(user.clone())).await?;
    let user = User::find(user.id).await?.unwrap();

    app.get("/settings/profile")
        .acting_as(&user)
        .await
        .assert_see("id=\"email-code\"");
    app.post("/settings/email")
        .acting_as(&user)
        .form([("email", "moved@example.com")])
        .await
        .assert_session_has("flash.error", "auth.two_factor.invalid_code");
    app.post("/settings/email")
        .acting_as(&user)
        .form([("email", "moved@example.com"), ("code", current(&secret).as_str())])
        .await
        .assert_session_has("flash.success", "auth.email_change.sent");
    Ok(())
}

#[laravel::test]
async fn the_wrong_answers_allowed_follow_login_protection(app: Application) -> laravel::Result<()> {
    settings::update(&[("login.two_factor_attempts".into(), "2".into())])
        .await?
        .ok();
    let user = member("two@example.com").await?;
    arm(Account::User(user)).await?;
    let raw = auth::request_magic_link("two@example.com").await?;
    let started = app.post(format!("/login/magic/{raw}")).await;

    let wrong = app
        .post("/login/2fa")
        .with_cookies_from(&started)
        .form([("code", "000000")])
        .await;
    wrong.assert_redirect_to("/login/2fa");
    app.post("/login/2fa")
        .with_cookies_from(&wrong)
        .form([("code", "000000")])
        .await
        .assert_session_has("flash.error", "auth.two_factor.too_many_attempts");
    Ok(())
}

#[laravel::test]
async fn the_two_factor_step_expires_after_its_setting(app: Application) -> laravel::Result<()> {
    let user = member("late@example.com").await?;
    let deadline = laravel::now().timestamp().as_second() - 1;
    app.get("/login/2fa")
        .with_session(json!({ "pending_2fa": format!("user:{}:{deadline}:5", user.id) }))
        .await
        .assert_redirect_to("/login");
    Ok(())
}

#[laravel::test]
async fn a_stale_setup_page_does_not_disarm_a_confirmed_secret(_app: Application) -> laravel::Result<()> {
    let user = member("tabs@example.com").await?;
    let mut first_tab = Account::User(user.clone());
    let mut second_tab = Account::User(user.clone());
    let setup = two_factor::setup(&mut first_tab).await?.unwrap();
    let mut confirming = Account::User(User::find(user.id).await?.unwrap());
    two_factor::confirm(&mut confirming, &current(&setup.secret))
        .await?
        .unwrap();

    assert!(matches!(
        two_factor::setup(&mut second_tab).await?,
        Err(two_factor::Error::AlreadyOn)
    ));
    let stored = User::find(user.id).await?.unwrap();
    assert!(stored.totp_confirmed_at.is_some());
    assert_eq!(stored.totp_secret.map(|secret| secret.to_string()), Some(setup.secret));
    Ok(())
}

#[laravel::test]
async fn a_code_for_a_replaced_secret_does_not_arm(_app: Application) -> laravel::Result<()> {
    let user = member("replaced@example.com").await?;
    let mut first_tab = Account::User(user.clone());
    let first = two_factor::setup(&mut first_tab).await?.unwrap();
    let mut second_tab = Account::User(user.clone());
    two_factor::setup(&mut second_tab).await?.unwrap();

    assert!(matches!(
        two_factor::confirm(&mut first_tab, &current(&first.secret)).await?,
        Err(two_factor::Error::NotPending)
    ));
    assert!(User::find(user.id).await?.unwrap().totp_confirmed_at.is_none());
    Ok(())
}

#[laravel::test]
async fn a_stale_tab_regenerating_codes_does_not_rearm_a_disabled_secret(_app: Application) -> laravel::Result<()> {
    let user = member("rearm@example.com").await?;
    let (secret, codes) = arm(Account::User(user.clone())).await?;
    let mut disabling = Account::User(User::find(user.id).await?.unwrap());
    let mut regenerating = Account::User(User::find(user.id).await?.unwrap());

    two_factor::disable(&mut disabling, &codes[0]).await?.unwrap();
    let next = two_factor::code_at(&secret, laravel::now().timestamp().as_second() + 30).unwrap();

    assert!(matches!(
        two_factor::regenerate_recovery(&mut regenerating, &next).await?,
        Err(two_factor::Error::NotEnabled)
    ));
    let stored = User::find(user.id).await?.unwrap();
    assert!(stored.totp_confirmed_at.is_none());
    assert!(stored.totp_secret.is_none());
    Ok(())
}

#[laravel::test]
async fn operators_may_skip_mfa_outside_production(app: Application) -> laravel::Result<()> {
    let admin = create!(Admin {
        email: "operator@example.com"
    })
    .await?;
    app.get("/admin/dashboard").acting_as(&admin).await.assert_ok();
    Ok(())
}

fn app_with_required_operator_mfa() -> Application {
    app::testing::configure().with_env("ADMIN_REQUIRE_MFA", "true").create()
}

#[laravel::test(app = app_with_required_operator_mfa)]
async fn required_operator_mfa_can_enroll_with_global_two_factor_off(app: Application) -> laravel::Result<()> {
    switch("security.two_factor_enabled", false).await?;
    let admin = create!(Admin {
        email: "operator@example.com"
    })
    .await?;
    app.get("/admin/dashboard")
        .acting_as(&admin)
        .await
        .assert_redirect_to("/admin/settings/two-factor");
    app.get("/admin/settings/two-factor")
        .acting_as(&admin)
        .await
        .assert_ok();
    app.post("/admin/settings/two-factor/enable")
        .acting_as(&admin)
        .form([("code", "")])
        .await
        .assert_redirect_to("/admin/settings/two-factor");
    assert!(Admin::find(admin.id).await?.expect("admin").totp_secret.is_some());
    app.post("/admin/settings/two-factor/disable")
        .acting_as(&admin)
        .form([("code", "123456")])
        .await
        .assert_status(403);
    Ok(())
}

#[laravel::test]
async fn an_armed_member_deletes_the_account_with_a_code(app: Application) -> laravel::Result<()> {
    let user = member("leaving@example.com").await?;
    let (secret, _) = arm(Account::User(user.clone())).await?;
    let user = User::find(user.id).await?.unwrap();

    app.get("/settings/profile")
        .acting_as(&user)
        .await
        .assert_see("id=\"delete-code\"");
    app.delete("/settings/profile")
        .acting_as(&user)
        .form([("confirm", "DELETE")])
        .await
        .assert_session_has("flash.error", "auth.two_factor.invalid_code");
    app.assert_model_exists(&user).await;
    app.delete("/settings/profile")
        .acting_as(&user)
        .form([("confirm", "DELETE"), ("code", current(&secret).as_str())])
        .await;
    app.assert_model_missing(&user).await;
    Ok(())
}

#[laravel::test]
async fn removing_a_passkey_takes_a_code(app: Application) -> laravel::Result<()> {
    let user = member("keys@example.com").await?;
    let (secret, _) = arm(Account::User(user.clone())).await?;
    let passkey = create!(Passkey {
        user_id: Some(user.id),
        name: "Laptop",
        credential_id: "abc",
        credential: "{}"
    })
    .await?;
    let user = User::find(user.id).await?.unwrap();
    let url = format!("/settings/two-factor/passkeys/{}/delete", passkey.id);

    app.post(&url)
        .acting_as(&user)
        .await
        .assert_session_has("flash.error", "auth.two_factor.invalid_code");
    app.assert_model_exists(&passkey).await;
    app.post(&url)
        .acting_as(&user)
        .form([("code", current(&secret).as_str())])
        .await
        .assert_session_has("flash.success", "settings.two_factor.passkey_removed");
    app.assert_model_missing(&passkey).await;
    Ok(())
}
