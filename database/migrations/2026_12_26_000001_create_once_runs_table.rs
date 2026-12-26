use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("once_runs", |table| {
            table.id();
            // Names one dispatch of a job; every copy of it carries the same.
            table.string("token").length(100).unique();
            // The run holding the token.
            table.string("owner").length(64);
            table.boolean("done").default(false);
            table.timestamp("claimed_at");

            table.index("claimed_at");
        })
        .await
}
