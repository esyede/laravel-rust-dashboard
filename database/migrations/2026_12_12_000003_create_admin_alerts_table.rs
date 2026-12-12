use laravel::db::Transaction;

/// What the watcher told the admins about, so each kind waits out its
/// cooldown and the dashboard can show what is wrong.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("admin_alerts", |table| {
            table.id();
            table.string("kind").length(30);
            table.big_integer("count").unsigned().default(0);
            table.timestamp("created_at");
            table.index(["kind", "created_at"]);
        })
        .await
}
