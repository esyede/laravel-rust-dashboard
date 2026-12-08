use laravel::db::seeder;
use laravel::model::{create, update};

use crate::models::{Admin, Team, TeamUser, User};

/// A minimal demo: an onboarded member who owns "Acme Inc", and the root admin.
#[seeder(default, without_events)]
pub async fn database() -> laravel::Result<()> {
    let now = laravel::now();

    let mut demo = create!(User {
        name: "Demo",
        email: "demo@saas.test",
        locale: "en",
        email_verified_at: now.clone(),
        terms_accepted_at: now.clone(),
    })
    .await?;

    let team = create!(Team {
        name: "Acme Inc",
        owner_id: demo.id
    })
    .await?;
    create!(TeamUser {
        team_id: team.id,
        user_id: demo.id,
        role: "owner"
    })
    .await?;
    update!(demo {
        current_team_id: team.id
    })
    .await?;

    create!(Admin {
        name: "Root",
        email: "admin@saas.test",
        locale: "en",
        email_verified_at: now,
    })
    .await?;

    Ok(())
}
