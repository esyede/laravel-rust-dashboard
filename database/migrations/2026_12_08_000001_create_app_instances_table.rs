use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("app_instances", |table| {
            table.string("name").length(191).primary();
            table.timestamp("expires_at");
        })
        .await
}
