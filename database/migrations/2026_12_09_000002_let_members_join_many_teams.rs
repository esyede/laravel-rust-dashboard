use laravel::db::Transaction;

/// A member may own and join several teams, once each. MySQL needs an index
/// on `user_id` for its foreign key before the unique one goes.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("team_user", |table| {
            table.index("user_id");
            table.unique(["team_id", "user_id"]);
        })
        .await?;
    tx.schema()
        .alter("team_user", |table| {
            table.drop_unique(["user_id"]);
        })
        .await
}
