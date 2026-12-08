use app::models::{Admin, KycSubmission, User};
use app::services::settings;
use laravel::http::client::Attachment;
use laravel::model::create;
use laravel::storage;
use laravel::testing::prelude::*;

async fn member() -> laravel::Result<User> {
    settings::update(&[("features.kyc".into(), "true".into())]).await?.ok();
    create!(User {
        name: "Taylor",
        email: "taylor@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await
}

async fn admin() -> laravel::Result<Admin> {
    create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en"
    })
    .await
}

#[laravel::test]
async fn a_member_submits_encrypted_photos(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let user = member().await?;

    app.get("/settings/profile")
        .acting_as(&user)
        .await
        .assert_see(r#"data-kyc-banner="none""#);
    app.post("/settings/kyc")
        .acting_as(&user)
        .attach("document", Attachment::fake("id.pdf", 10))
        .await
        .assert_status(422)
        .assert_see(r#"id="document-error""#)
        .assert_see(r#"id="selfie-error""#);

    app.post("/settings/kyc")
        .acting_as(&user)
        .attach("document", Attachment::fake_image("id.png", 64, 40))
        .attach("selfie", Attachment::fake_image("me.png", 64, 64))
        .await
        .assert_redirect_to("/settings/kyc")
        .assert_session_has("flash.success", "kyc.submitted");
    let row = KycSubmission::first_where(KycSubmission::user_id.eq(user.id))
        .await?
        .unwrap();
    assert_eq!(
        (row.status.as_str(), row.document_mime.as_str()),
        ("pending", "image/png")
    );
    disk.assert_exists(&format!("kyc/{}", row.document_file)).await;
    let stored = storage::get(&format!("kyc/{}", row.document_file)).await?;
    assert!(!stored.starts_with(b"\x89PNG"), "files are encrypted at rest");

    app.post("/settings/kyc")
        .acting_as(&user)
        .attach("document", Attachment::fake_image("id.png", 64, 40))
        .attach("selfie", Attachment::fake_image("me.png", 64, 64))
        .await
        .assert_session_has("flash.error", "kyc.errors.already_active");
    Ok(())
}

#[laravel::test]
async fn an_admin_reviews_a_submission(app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    let user = member().await?;
    let admin = admin().await?;
    app.post("/settings/kyc")
        .acting_as(&user)
        .attach("document", Attachment::fake_image("id.png", 64, 40))
        .attach("selfie", Attachment::fake_image("me.png", 64, 64))
        .await;
    let row = KycSubmission::first_where(KycSubmission::user_id.eq(user.id))
        .await?
        .unwrap();

    app.get("/admin/kyc")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see(&format!(r#"data-kyc="{}""#, row.id));
    app.get(format!("/admin/kyc/{}/files/selfie", row.id))
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_header("Content-Type", "image/png");
    app.get(format!("/admin/kyc/{}/files/selfie", row.id))
        .acting_as(&user)
        .await
        .assert_redirect_to("/admin/login");

    app.post(format!("/admin/kyc/{}/reject", row.id))
        .acting_as(&admin)
        .form([("reason", "")])
        .await
        .assert_invalid(&["reason"]);
    app.post(format!("/admin/kyc/{}/reject", row.id))
        .acting_as(&admin)
        .form([("reason", "Blurry photo")])
        .await
        .assert_session_has("flash.success", "admin.kyc.rejected");
    app.assert_database_has("notifications", json!({ "user_id": user.id, "type": "kyc.rejected" }))
        .await;
    app.post(format!("/admin/kyc/{}/approve", row.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.error", "admin.kyc.not_pending");

    app.get("/settings/kyc")
        .acting_as(&user)
        .await
        .assert_see("Blurry photo")
        .assert_see(r#"id="kyc-form""#);
    Ok(())
}
