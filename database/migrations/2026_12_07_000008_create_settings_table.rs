use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("settings", |table| {
            table.id();
            table.string("key").unique();
            table.jsonb("value").nullable();
            table.string("group").default("");
            table.timestamps();
        })
        .await
}
