use app::models::{Admin, Banner, News, Team, User};
use app::services::{content, settings, team};
use laravel::http::client::Attachment;
use laravel::model::create;
use laravel::storage;
use laravel::testing::prelude::*;

async fn member() -> laravel::Result<(User, Team)> {
    let mut user = create!(User {
        name: "Taylor",
        email: "taylor@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    let team = team::create_team(&mut user, "Acme").await?.expect("team");
    Ok((user, team))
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
async fn admins_manage_the_dashboard_banners(app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    let admin = admin().await?;
    let (user, team) = member().await?;

    app.post("/admin/banners")
        .acting_as(&admin)
        .form([("title", "Spring"), ("link_url", "//evil.example"), ("sort_order", "1")])
        .attach("image", Attachment::fake_image("a.png", 120, 50))
        .await
        .assert_status(422)
        .assert_see(r#"id="link_url-error""#);
    app.post("/admin/banners")
        .acting_as(&admin)
        .form([
            ("title", "Spring"),
            ("link_url", "/news"),
            ("sort_order", "1"),
            ("is_active", "true"),
        ])
        .await
        .assert_status(422)
        .assert_see(r#"id="image-error""#);
    app.post("/admin/banners")
        .acting_as(&admin)
        .form([
            ("title", "Spring"),
            ("link_url", "/news"),
            ("sort_order", "1"),
            ("is_active", "true"),
        ])
        .attach("image", Attachment::fake_image("a.png", 120, 50))
        .await
        .assert_redirect_to("/admin/banners")
        .assert_session_has("flash.success", "banners.admin.created");
    let banner = Banner::first_where(Banner::title.eq("Spring")).await?.unwrap();
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.banner_created", "subject_id": banner.id }),
    )
    .await;

    app.get(format!("/teams/{}/dashboard", team.id))
        .acting_as(&user)
        .await
        .assert_see(r#"data-banners="1""#)
        .assert_see(&format!(r#"data-banner="{}""#, banner.id));
    app.get(format!("/banners/{}/image", banner.id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_header("Content-Type", "image/png");

    app.patch(format!("/admin/banners/{}", banner.id))
        .acting_as(&admin)
        .form([("title", "Spring"), ("link_url", ""), ("sort_order", "2")])
        .await
        .assert_session_has("flash.success", "banners.admin.updated");
    let hidden = Banner::find(banner.id).await?.unwrap();
    assert!(!hidden.is_active && hidden.link_url.is_none());
    assert_eq!(
        hidden.image_file, banner.image_file,
        "an edit without an image keeps it"
    );
    app.get(format!("/banners/{}/image", banner.id))
        .acting_as(&user)
        .await
        .assert_not_found();
    app.get(format!("/admin/banners/{}/image", banner.id))
        .acting_as(&admin)
        .await
        .assert_ok();

    app.get(format!("/admin/banners/{}/edit", banner.id))
        .acting_as(&admin)
        .header("HX-Request", "true")
        .await
        .assert_ok()
        .assert_see(r#"id="banner-form""#)
        .assert_see(r#"class="modal-header""#)
        .assert_dont_see("<html");
    app.get("/admin/banners/create")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see(r#"class="box modal-page""#);

    app.delete(format!("/admin/banners/{}", banner.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.success", "banners.admin.deleted");
    assert!(Banner::find(banner.id).await?.is_none());
    Ok(())
}

#[laravel::test]
async fn members_read_published_news(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;
    let (user, team) = member().await?;

    app.post("/admin/news")
        .acting_as(&admin)
        .form([("title", ""), ("body", "<p></p>"), ("status", "published")])
        .await
        .assert_status(422)
        .assert_see(r#"id="title-error""#)
        .assert_see(r#"id="body-error""#);
    app.post("/admin/news")
        .acting_as(&admin)
        .form([
            ("title", "Launch"),
            ("body", r#"<p>We <b>launched</b><script>alert(1)</script></p>"#),
            ("status", "published"),
        ])
        .await
        .assert_redirect_to("/admin/news")
        .assert_session_has("flash.success", "news.admin.created");
    app.post("/admin/news")
        .acting_as(&admin)
        .form([
            ("title", "Later"),
            ("body", "<p>Soon</p>"),
            ("status", "published"),
            (
                "published_at",
                &laravel::now()
                    .in_tz("UTC")?
                    .checked_add(laravel::time::SignedDuration::from_mins(10))?
                    .strftime("%Y-%m-%dT%H:%M")
                    .to_string(),
            ),
        ])
        .await;
    app.post("/admin/news")
        .acting_as(&admin)
        .form([("title", "Draft"), ("body", "<p>Wip</p>"), ("status", "draft")])
        .await;
    let launch = News::first_where(News::title.eq("Launch")).await?.unwrap();
    let later = News::first_where(News::title.eq("Later")).await?.unwrap();
    let draft = News::first_where(News::title.eq("Draft")).await?.unwrap();
    assert!(!launch.body.contains("script"));
    assert_eq!(
        [
            content::status(&launch),
            content::status(&later),
            content::status(&draft)
        ],
        ["published", "scheduled", "draft"]
    );
    app.get("/admin/news?status=scheduled")
        .acting_as(&admin)
        .await
        .assert_see(&format!(r#"data-news="{}""#, later.id))
        .assert_dont_see(&format!(r#"data-news="{}""#, launch.id));

    app.get(format!("/teams/{}/dashboard", team.id))
        .acting_as(&user)
        .await
        .assert_see(r#"id="dashboard-news""#)
        .assert_see(&format!(r#"data-news="{}""#, launch.id))
        .assert_dont_see(&format!(r#"data-news="{}""#, later.id));
    app.get(format!("/news/{}", launch.id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_see("<b>launched</b>")
        .assert_see("1 reader");
    app.get(format!("/news/{}", launch.id))
        .acting_as(&user)
        .await
        .assert_see("1 reader");
    for hidden in [later.id, draft.id] {
        app.get(format!("/news/{hidden}"))
            .acting_as(&user)
            .await
            .assert_not_found();
    }
    app.get("/news?page=9")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_see(&format!(r#"data-news="{}""#, launch.id));

    app.delete(format!("/admin/news/{}", launch.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.success", "news.admin.deleted");
    app.get(format!("/news/{}", launch.id))
        .acting_as(&user)
        .await
        .assert_not_found();
    Ok(())
}

#[laravel::test]
async fn editor_images_are_uploaded_and_served(app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    let admin = admin().await?;
    app.post("/admin/news/images")
        .acting_as(&admin)
        .attach("image", Attachment::fake("x.pdf", 1))
        .await
        .assert_status(422)
        .assert_json_path("error", "Use a JPG, PNG or WebP image.");
    let response = app
        .post("/admin/news/images")
        .acting_as(&admin)
        .attach("image", Attachment::fake_image("x.png", 10, 10))
        .await;
    response.assert_ok();
    let url = response.json()["url"].as_str().unwrap().to_string();
    assert!(url.starts_with("/media/news/") && url.ends_with(".png"));
    app.get(&url)
        .await
        .assert_ok()
        .assert_header("Content-Type", "image/png");
    app.get("/media/news/..%2Fsecret.png").await.assert_not_found();
    Ok(())
}

#[laravel::test]
async fn published_news_is_announced_once(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;
    let (user, _) = member().await?;
    settings::update(&[("features.notifications".into(), "true".into())])
        .await?
        .ok();
    app.post("/admin/news")
        .acting_as(&admin)
        .form([("title", "Launch"), ("body", "<p>Hello</p>"), ("status", "published")])
        .await;

    assert_eq!(content::notify_due().await?, (1, 1));
    assert_eq!(content::notify_due().await?, (0, 0));
    app.assert_database_has(
        "notifications",
        json!({ "user_id": user.id, "type": "news.published", "title": "News: Launch" }),
    )
    .await;
    Ok(())
}

#[laravel::test]
async fn news_is_gone_while_the_feature_is_off(app: Application) -> laravel::Result<()> {
    let (user, _) = member().await?;
    settings::update(&[("features.news".into(), "false".into())])
        .await?
        .ok();
    app.get("/news").acting_as(&user).await.assert_not_found();
    Ok(())
}

#[laravel::test]
async fn the_editor_image_limit_follows_the_news_setting(app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    let admin = admin().await?;
    settings::update(&[("news.image_max_mb".into(), "1".into())])
        .await?
        .ok();
    app.post("/admin/news/images")
        .acting_as(&admin)
        .attach("image", Attachment::fake("big.png", 1100))
        .await
        .assert_status(422)
        .assert_json_path("error", "The image must be 1 MB or smaller.");
    Ok(())
}

fn banner_input(title: &str, image: Option<&[u8]>) -> content::BannerInput {
    content::BannerInput {
        title: title.into(),
        link_url: String::new(),
        sort_order: 1,
        active: true,
        image: image.map(|bytes| [b"\x89PNG\r\n\x1a\n".as_slice(), bytes].concat()),
    }
}

#[laravel::test]
async fn a_banner_saved_from_a_stale_form_keeps_the_new_image(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    let banner = content::create_banner(banner_input("Spring", Some(b"first"))).await?;
    let stale = Banner::find(banner.id).await?.unwrap();

    assert!(content::update_banner(&stale, banner_input("Spring", Some(b"second"))).await?);
    let replaced = Banner::find(banner.id).await?.unwrap();
    assert!(storage::missing(&format!("banners/{}", banner.image_file)).await?);

    assert!(!content::update_banner(&stale, banner_input("Summer", None)).await?);
    let kept = Banner::find(banner.id).await?.unwrap();
    assert_eq!(
        (kept.title.as_str(), &kept.image_file),
        ("Spring", &replaced.image_file)
    );
    assert!(storage::exists(&format!("banners/{}", kept.image_file)).await?);

    content::delete_banner(&stale).await?;
    assert!(storage::missing(&format!("banners/{}", replaced.image_file)).await?);
    Ok(())
}

#[laravel::test]
async fn editor_images_no_article_shows_are_pruned(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    let shown = format!("{}.png", "a".repeat(32));
    let dropped = format!("{}.jpg", "b".repeat(32));
    for name in [&shown, &dropped] {
        storage::put(&format!("{}/{name}", content::NEWS_IMAGE_FOLDER), b"img".to_vec()).await?;
    }
    create!(News {
        title: "With a picture",
        body: format!(r#"<p><img src="{}{shown}"></p>"#, content::NEWS_IMAGE_PATH),
        format: "html"
    })
    .await?;

    // Within the grace a form may still be saved with it.
    assert_eq!(
        content::prune_news_images(std::time::Duration::from_secs(3600)).await?,
        0
    );
    assert_eq!(content::prune_news_images(std::time::Duration::ZERO).await?, 1);
    assert!(storage::exists(&format!("{}/{shown}", content::NEWS_IMAGE_FOLDER)).await?);
    assert!(storage::missing(&format!("{}/{dropped}", content::NEWS_IMAGE_FOLDER)).await?);
    Ok(())
}

#[laravel::test]
async fn a_resubmitted_create_makes_one_article_and_one_banner(app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    let admin = admin().await?;
    for _ in 0..2 {
        app.post("/admin/news")
            .acting_as(&admin)
            .form([("title", "Launch"), ("body", "<p>Live</p>"), ("status", "published")])
            .await
            .assert_redirect_to("/admin/news");
        app.post("/admin/banners")
            .acting_as(&admin)
            .form([
                ("title", "Spring"),
                ("link_url", "/news"),
                ("sort_order", "1"),
                ("is_active", "true"),
            ])
            .attach("image", Attachment::fake_image("a.png", 120, 50))
            .await
            .assert_redirect_to("/admin/banners");
    }

    assert_eq!(News::query().filter(News::title.eq("Launch")).count().await?, 1);
    assert_eq!(Banner::query().filter(Banner::title.eq("Spring")).count().await?, 1);
    Ok(())
}

#[laravel::test]
async fn dashboard_content_is_kept_until_it_changes_or_the_next_article_goes_live(
    app: Application,
) -> laravel::Result<()> {
    let admin = admin().await?;
    let (user, _) = member().await?;
    let shown = async || {
        app.scope(async || Ok::<_, laravel::Error>(content::latest_cards(&user).await?.len()))
            .await
    };
    let input = |title: &str| content::NewsInput {
        title: title.into(),
        body: "<p>1</p>".into(),
        format: "html",
        publish: true,
        published_at: String::new(),
    };
    assert_eq!(shown().await?, 0);
    let first = content::create_news(&admin, &input("One"), "UTC").await?;
    assert_eq!(shown().await?, 1);

    // Straight into the table: nobody asks it again until the entry ends,
    // which is when the next article goes live.
    create!(News {
        title: "Two",
        body: "2",
        format: "html",
        published_at: laravel::now() + 10.seconds()
    })
    .await?;
    assert_eq!(shown().await?, 1);
    settings::forget_cache().await;
    assert_eq!(shown().await?, 1);
    app.travel(11.seconds());
    assert_eq!(shown().await?, 2);

    content::delete_news(&first).await?;
    assert_eq!(shown().await?, 1);
    Ok(())
}
