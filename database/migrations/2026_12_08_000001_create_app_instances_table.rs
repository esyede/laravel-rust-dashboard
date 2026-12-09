use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("app_instances", |table| {
            table.string("name").length(191).primary();
            table.timestamp("expires_at");
        })
        .await
}
