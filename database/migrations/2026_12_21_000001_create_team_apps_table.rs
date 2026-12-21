use laravel::db::Transaction;

/// The applications a team switched on. Switching one off deletes its row
/// and keeps the app's data.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("team_apps", |table| {
            table.id();
            table.foreign_id("team_id").constrained().cascade_on_delete();
            table.string("app").length(30);
            table.foreign_id("enabled_by").nullable().references("users").null_on_delete();
            table.timestamp("created_at");

            table.unique(["team_id", "app"]);
            table.index("app");
        })
        .await
}
