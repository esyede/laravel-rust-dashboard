use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("mail_suppressions", |table| {
            table.id();
            table.string("email").unique();
            table.string("reason").length(255).default("");
            table.timestamp("created_at");
        })
        .await
}
