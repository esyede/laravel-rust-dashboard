use app::models::{Admin, User, UserDevice};
use app::services::auth;
use laravel::mail::{self, Message};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

const MAC_CHROME: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 Chrome/120.0 Safari/537.36";
const IPHONE_SAFARI: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Version/17.0 Mobile/15E148 Safari/604.1";

async fn member(email: &str) -> laravel::Result<User> {
    create!(User {
        name: "Taylor",
        email: email,
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await
}

async fn sign_in(app: &Application, email: &str, agent: &str) -> laravel::Result<TestResponse> {
    let raw = auth::request_magic_link(email).await?;
    Ok(app
        .post(format!("/login/magic/{raw}"))
        .header("User-Agent", agent)
        .await)
}

#[laravel::test]
async fn a_new_kind_of_device_is_announced(app: Application) -> laravel::Result<()> {
    let user = member("taylor@example.com").await?;
    let mail = mail::fake();

    sign_in(&app, "taylor@example.com", MAC_CHROME).await?;
    sign_in(&app, "taylor@example.com", MAC_CHROME).await?;
    assert_eq!(
        mail.queued::<Message>().len(),
        0,
        "the first kind of device is not news"
    );

    sign_in(&app, "taylor@example.com", IPHONE_SAFARI).await?;
    mail.assert_queued_where::<Message>(|queued| {
        queued.has_to("taylor@example.com") && queued.html().is_some_and(|html| html.contains("/devices/revoke/"))
    });
    app.assert_database_has(
        "notifications",
        json!({ "user_id": user.id, "type": "security.new_device" }),
    )
    .await;
    app.assert_database_has(
        "user_devices",
        json!({ "user_id": user.id, "browser": "Safari", "os": "iPhone" }),
    )
    .await;
    Ok(())
}

#[laravel::test]
async fn a_signed_out_device_loses_its_session(app: Application) -> laravel::Result<()> {
    let user = member("two@example.com").await?;
    let laptop = sign_in(&app, "two@example.com", MAC_CHROME).await?;
    let phone = sign_in(&app, "two@example.com", IPHONE_SAFARI).await?;

    app.get("/settings/devices")
        .with_cookies_from(&laptop)
        .await
        .assert_ok()
        .assert_see(r#"data-current="true""#);
    let phone_row = UserDevice::first_where(UserDevice::user_id.eq(user.id) & UserDevice::os.eq("iPhone"))
        .await?
        .unwrap();

    app.delete(format!("/settings/devices/{}", phone_row.id))
        .with_cookies_from(&laptop)
        .await
        .assert_redirect_to("/settings/devices")
        .assert_session_has("flash.success", "devices.revoked");
    app.get("/dashboard")
        .with_cookies_from(&phone)
        .await
        .assert_redirect_to("/login");
    app.get("/settings/profile")
        .with_cookies_from(&laptop)
        .await
        .assert_ok();
    Ok(())
}

#[laravel::test]
async fn the_email_link_signs_the_device_out_without_a_session(app: Application) -> laravel::Result<()> {
    let user = member("link@example.com").await?;
    sign_in(&app, "link@example.com", MAC_CHROME).await?;
    let raw = "raw-revoke-token";
    let device = UserDevice::first_where(UserDevice::user_id.eq(user.id)).await?.unwrap();
    laravel::db::table("user_devices")
        .filter(laravel::db::col("id").eq(device.id))
        .update(laravel::db::values! { revoke_token_hash: auth::hash_token(raw) })
        .await?;

    app.get(format!("/devices/revoke/{raw}"))
        .await
        .assert_ok()
        .assert_see("Chrome · macOS");
    assert!(
        UserDevice::find(device.id).await?.unwrap().revoked_at.is_none(),
        "GET only asks"
    );

    app.post(format!("/devices/revoke/{raw}"))
        .await
        .assert_redirect_to("/login")
        .assert_session_has("flash.success", "devices.email_revoked");
    assert!(UserDevice::find(device.id).await?.unwrap().revoked_at.is_some());
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "device.revoked_by_email", "actor_type": "system" }),
    )
    .await;
    app.post(format!("/devices/revoke/{raw}"))
        .await
        .assert_session_has("flash.error", "devices.email_revoke_missing");
    Ok(())
}

#[laravel::test]
async fn an_admin_signs_a_member_out_everywhere(app: Application) -> laravel::Result<()> {
    let user = member("taken@example.com").await?;
    let session = sign_in(&app, "taken@example.com", MAC_CHROME).await?;
    let admin = create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await?;

    app.post(format!("/admin/users/{}/devices/sign-out", user.id))
        .acting_as(&admin)
        .await
        .assert_redirect_to(format!("/admin/users/{}", user.id))
        .assert_session_has("flash.success", "admin.users.devices_revoked");
    app.get("/dashboard")
        .with_cookies_from(&session)
        .await
        .assert_redirect_to("/login");
    Ok(())
}

#[laravel::test]
async fn logging_out_takes_the_device_off_the_list(app: Application) -> laravel::Result<()> {
    let user = member("out@example.com").await?;
    let laptop = sign_in(&app, "out@example.com", MAC_CHROME).await?;

    app.post("/logout")
        .with_cookies_from(&laptop)
        .await
        .assert_redirect_to("/login");

    let device = UserDevice::first_where(UserDevice::user_id.eq(user.id)).await?.unwrap();
    assert!(device.revoked_at.is_some());
    Ok(())
}

#[laravel::test]
async fn a_session_whose_first_requests_overlap_registers_one_device(_app: Application) -> laravel::Result<()> {
    use app::services::devices::once_per_session;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    let calls = AtomicU64::new(0);
    let register = || async {
        let id = calls.fetch_add(1, Ordering::SeqCst) + 1;
        tokio::time::sleep(Duration::from_millis(50)).await;
        Ok(id)
    };

    let (first, second) = tokio::join!(
        once_per_session("session-a", register),
        once_per_session("session-a", register)
    );
    assert_eq!((first?, second?), (Some(1), Some(1)));
    assert_eq!(calls.load(Ordering::SeqCst), 1, "one device for the session");

    assert_eq!(once_per_session("session-b", register).await?, Some(2));
    Ok(())
}
