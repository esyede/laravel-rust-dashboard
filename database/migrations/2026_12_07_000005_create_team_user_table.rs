use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("team_user", |table| {
            table.id();
            table.foreign_id("team_id").constrained().cascade_on_delete();
            // One team per user (D3): a user owns or joins exactly one team.
            table.foreign_id("user_id").unique().constrained().cascade_on_delete();
            table.string("role").length(20);
            table.timestamps();

            table.index("team_id");
        })
        .await
}
