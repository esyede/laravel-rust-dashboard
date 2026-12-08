use app::models::{
    Admin, ApiToken, Banner, Invoice, KycSubmission, News, PaymentChannel, Plan, Subscription, Team, TeamInvitation,
    TeamUser, User,
};
use app::seeders;
use app::services::{content, kyc, two_factor};
use laravel::storage;
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_demo_seeder_tells_the_whole_story(app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    app.seed(seeders::database).await;

    assert_eq!(Admin::query().count().await?, 3);
    assert_eq!(Plan::query().count().await?, 4);
    assert_eq!(PaymentChannel::query().count().await?, 12);
    // 41 people signed up; Rina's account was deleted.
    assert_eq!(User::query().count().await?, 40);
    // Twelve teams were founded; Gilang Temp was deleted.
    assert_eq!(Team::query().count().await?, 11);
    assert_eq!(Subscription::query().count().await?, 8);
    assert_eq!(Banner::query().count().await?, 3);
    assert_eq!(News::query().count().await?, 8);
    // Eleven submissions; Rina's went with her account.
    assert_eq!(KycSubmission::query().count().await?, 10);

    let globex = Team::first_where(Team::name.eq("Globex Corp")).await?.unwrap();
    assert_eq!(
        TeamUser::query()
            .filter(TeamUser::team_id.eq(globex.id))
            .count()
            .await?,
        6
    );

    let invoices = |status: &'static str| Invoice::query().filter(Invoice::status.eq(status)).count();
    assert_eq!(
        (
            invoices("paid").await?,
            invoices("unpaid").await?,
            invoices("canceled").await?,
            invoices("expired").await?
        ),
        (8, 2, 2, 1)
    );
    // Old contact (expired), newbie and Putri at Initech; the declined and revoked ones are gone.
    assert_eq!(
        TeamInvitation::query()
            .filter(TeamInvitation::accepted_at.is_null())
            .count()
            .await?,
        3
    );
    assert_eq!(
        ApiToken::query()
            .filter(ApiToken::revoked_at.is_not_null())
            .count()
            .await?,
        2
    );

    let demo = User::first_where(User::email.eq("demo@saas.test")).await?.unwrap();
    let submission = kyc::latest(&demo).await?.unwrap();
    let (photo, mime) = kyc::file(&submission, "document").await?;
    assert_eq!(kyc::sniff(&photo, usize::MAX), Ok("image/png"));
    assert_eq!(mime, "image/png");

    let banner = Banner::query().first().await?.unwrap();
    assert!(content::banner_image(&banner).await?.starts_with(b"\x89PNG"));

    let hana = User::first_where(User::email.eq("hana@saas.test")).await?.unwrap();
    let account = two_factor::Account::User(hana);
    let code = two_factor::code_at(seeders::DEMO_TOTP_SECRET, laravel::now().timestamp().as_second()).unwrap();
    assert!(two_factor::verify(&account, &code).await?.is_ok());

    Ok(())
}

#[laravel::test]
async fn the_demo_seeder_runs_once(app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    app.seed(seeders::database).await;

    seeders::database().await?;

    assert_eq!(User::query().count().await?, 40);
    assert_eq!(Admin::query().count().await?, 3);
    Ok(())
}
