use app::models::User;
use app::services::key_rotation::{Count, Rotation};
use laravel::crypt::{self, Encrypter};
use laravel::db::{self, Values, col, values};
use laravel::model::create;
use laravel::storage;
use laravel::testing::prelude::*;

#[laravel::test]
async fn rotation_reencrypts_from_the_old_key(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    let cipher = laravel::config().app.cipher;
    let old_key = Encrypter::generate_key(cipher);
    let old = Encrypter::new(&old_key, cipher)?;
    let user = create!(User {
        name: "Taylor",
        email: "taylor@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    db::table("users")
        .filter(col("id").eq(user.id))
        .update(Values::new().set("totp_secret", old.encrypt_string("JBSWY3DP")?))
        .await?;
    db::table("settings")
        .insert(values! {
            key: "mail.password",
            value: serde_json::Value::String(old.encrypt_string("hunter2")?),
            group: "mail",
            created_at: laravel::now().timestamp(),
            updated_at: laravel::now().timestamp(),
        })
        .await?;
    db::table("kyc_submissions").delete().await?;

    let wrong = Encrypter::generate_key(cipher);
    let (_, outcome) = Rotation::new(&wrong).map_err(laravel::Error::msg)?.run().await;
    assert!(outcome.is_err(), "a key that opens nothing is refused");

    let mut dry = Rotation::new(&old_key).map_err(laravel::Error::msg)?;
    dry.dry_run = true;
    let (result, outcome) = dry.run().await;
    outcome?;
    assert_eq!(
        result["users"],
        Count {
            rotated: 1,
            current: 0,
            failed: 0
        }
    );

    let rotation = Rotation::new(&old_key).map_err(laravel::Error::msg)?;
    let (result, outcome) = rotation.run().await;
    outcome?;
    assert_eq!(result["users"].rotated, 1);
    assert_eq!(result["settings"].rotated, 1);
    let sealed: String = db::table("users")
        .filter(col("id").eq(user.id))
        .pluck::<String>("totp_secret")
        .await?
        .remove(0);
    assert_eq!(crypt::decrypt_string(&sealed)?, "JBSWY3DP");

    let (result, _) = rotation.run().await;
    assert_eq!(
        result["users"],
        Count {
            rotated: 0,
            current: 1,
            failed: 0
        }
    );

    Ok(())
}
