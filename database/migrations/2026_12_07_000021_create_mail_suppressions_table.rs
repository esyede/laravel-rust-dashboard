use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("mail_suppressions", |table| {
            table.id();
            table.string("email").unique();
            table.string("reason").length(255).default("");
            table.timestamp("created_at");
        })
        .await
}
