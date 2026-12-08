use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("news_reads", |table| {
            table.id();
            table.foreign_id("news_id").references("news").cascade_on_delete();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.timestamp("created_at").nullable();

            table.unique(["news_id", "user_id"]);
            table.index("user_id");
        })
        .await
}
