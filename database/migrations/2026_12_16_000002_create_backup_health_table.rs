use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("backup_health", |table| {
            table.id();
            table.string("outcome");
            table.big_integer("success_at").nullable();
            table.string("archive").nullable();
        })
        .await
}
