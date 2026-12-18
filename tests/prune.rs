use app::models::User;
use app::services::{prune, team};
use laravel::db::{self, values};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::SignedDuration;

#[laravel::test]
async fn prune_deletes_rows_past_their_retention(_app: Application) -> laravel::Result<()> {
    let mut user = create!(User {
        name: "Taylor",
        email: "taylor@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    let now = laravel::now().timestamp();
    let hours = |n: i64| now - SignedDuration::from_hours(n);
    for (hash, expires_at) in [("old", hours(2)), ("fresh", hours(0) + SignedDuration::from_hours(1))] {
        db::table("auth_tokens")
            .insert(values! {
                email: "taylor@example.com",
                purpose: "login",
                token_hash: hash,
                expires_at: expires_at,
                created_at: now,
            })
            .await?;
    }
    for (title, read_at, created_at) in [
        ("old read", Some(now), hours(24 * 100)),
        ("old unread", None, hours(24 * 100)),
        ("new read", Some(now), now),
    ] {
        db::table("notifications")
            .insert(values! {
                user_id: user.id,
                type: "news",
                title: title,
                body: "",
                read_at: read_at,
                created_at: created_at,
            })
            .await?;
    }
    let acme = team::create_team(&mut user, "Acme").await?.expect("team");
    for (hash, expires_at, accepted_at) in [
        ("lapsed", hours(2), None),
        ("taken", hours(2), Some(hours(3))),
        ("open", now + SignedDuration::from_hours(1), None),
    ] {
        db::table("team_invitations")
            .insert(values! {
                team_id: acme.id,
                email: format!("{hash}@example.com"),
                role: "editor",
                token_hash: hash,
                invited_by: user.id,
                expires_at: expires_at,
                accepted_at: accepted_at,
                created_at: now,
            })
            .await?;
    }

    let result = prune::prune().await?;
    assert_eq!(result.get("auth_tokens"), Some(&1));
    assert_eq!(result.get("notifications"), Some(&1));
    let left: Vec<String> = db::table("notifications")
        .order_by("id")
        .pluck::<String>("title")
        .await?;
    assert_eq!(left, vec!["old unread", "new read"]);
    let invitations: Vec<String> = db::table("team_invitations")
        .order_by("id")
        .pluck::<String>("token_hash")
        .await?;
    assert_eq!(invitations, vec!["taken", "open"]);
    Ok(())
}
