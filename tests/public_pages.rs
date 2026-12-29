use app::models::Admin;
use laravel::model::create;
use laravel::testing::prelude::*;

#[laravel::test]
async fn visitors_can_read_landing_and_localized_public_pages(app: Application) -> laravel::Result<()> {
    let home = app.get("/").await;
    home.assert_ok()
        .assert_see("A workspace for your whole team")
        .assert_see("/register")
        .assert_see("Sign up")
        .assert_dont_see("site.home");
    for path in ["/faq", "/terms", "/privacy"] {
        let response = app.get(path).await;
        response
            .assert_ok()
            .assert_see_html(r#"href="/#features""#)
            .assert_see_html(r#"class="site-nav-action site-nav-signup" href="/register""#);
    }
    app.get("/faq").await.assert_ok().assert_see("How do I sign in?");
    app.get("/terms")
        .await
        .assert_ok()
        .assert_see_html(r#"href="/terms" aria-current="page">Terms"#);
    let locale = app.get("/locale/id").await;
    app.get("/")
        .with_cookies_from(&locale)
        .await
        .assert_ok()
        .assert_see("Beranda")
        .assert_see("Daftar")
        .assert_dont_see("site.sign_up");
    app.get("/faq")
        .with_cookies_from(&locale)
        .await
        .assert_ok()
        .assert_see("Pertanyaan umum");
    app.get("/terms")
        .with_cookies_from(&locale)
        .await
        .assert_ok()
        .assert_see("Ketentuan Layanan");
    app.get("/admin/public-pages/faq-en")
        .await
        .assert_redirect_to("/admin/login");
    app::services::settings::update(&[("auth.signup_enabled".to_owned(), "false".to_owned())])
        .await?
        .unwrap();
    app.get("/terms").await.assert_ok().assert_dont_see("site-nav-signup");
    Ok(())
}

#[laravel::test]
async fn platform_admin_can_edit_faq_and_terms_and_hide_faq(app: Application) -> laravel::Result<()> {
    let admin = create!(Admin {
        name: "Root",
        email: "root@example.test",
        totp_confirmed_at: laravel::now()
    })
    .await?;
    let faq = "/admin/public-pages/faq-en";
    app.get(faq)
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("How do I sign in?");
    app.post(faq)
        .acting_as(&admin)
        .form([("content", "[]")])
        .await
        .assert_status(422);
    app.post(faq)
        .acting_as(&admin)
        .form([(
            "content",
            r#"[{"question":"Can I edit the FAQ?","answer":"Updated answer."}]"#,
        )])
        .await
        .assert_redirect_to(faq);
    app.get("/faq").await.assert_ok().assert_see("Updated answer.");
    app.get("/").await.assert_ok().assert_see("Can I edit the FAQ?");

    let terms = "/admin/public-pages/terms-en";
    app.post(terms)
        .acting_as(&admin)
        .form([(
            "content",
            "<script>blocked-script</script><h2>Updated terms</h2><p>New content.</p>",
        )])
        .await
        .assert_redirect_to(terms);
    app.get("/terms")
        .await
        .assert_ok()
        .assert_see("<h2>Updated terms</h2>")
        .assert_dont_see("blocked-script");

    app.post(faq)
        .acting_as(&admin)
        .header("HX-Request", "true")
        .form([("visible", "false")])
        .await
        .assert_ok()
        .assert_see_html(r#"data-faq-visible="false""#)
        .assert_dont_see("public-page-editor");
    app.get("/faq").await.assert_status(404);
    app.get("/")
        .await
        .assert_ok()
        .assert_dont_see("Can I edit the FAQ?")
        .assert_dont_see("href=\"/faq\"");
    app.get("/terms").await.assert_ok().assert_see("Updated terms");
    app.post(faq)
        .acting_as(&admin)
        .form([("visible", "true")])
        .await
        .assert_redirect_to(faq);
    app.get("/faq").await.assert_ok().assert_see("Updated answer.");
    Ok(())
}

/// No route runs for a wrong method, so nothing the pages share is set.
#[laravel::test]
async fn a_wrong_method_gets_the_error_page(app: Application) {
    app.post("/login")
        .await
        .assert_status(405)
        .assert_see_html(r#"data-error="405""#);
}
