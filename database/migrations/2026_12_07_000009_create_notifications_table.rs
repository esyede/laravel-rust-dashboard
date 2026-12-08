use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("notifications", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("type");
            table.string("title");
            table.text("body");
            table.jsonb("data").nullable();
            table.timestamp("read_at").nullable();
            table.timestamp("created_at").index();

            table.index(["user_id", "read_at"]);
            table.index(["user_id", "id"]);
        })
        .await
}
