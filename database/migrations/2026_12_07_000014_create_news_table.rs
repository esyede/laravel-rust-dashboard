use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("news", |table| {
            table.id();
            table.string("title").length(200);
            table.text("body");
            table.string("format").length(10).default("text");
            // NULL is a draft; a future time is scheduled.
            table.timestamp("published_at").nullable().index();
            table.integer("views").unsigned().default(0);
            table.timestamp("notified_at").nullable();
            table.big_integer("notify_cursor").unsigned().default(0);
            table.timestamp("notify_lease_until").nullable();
            table.foreign_id("created_by").nullable();
            table.timestamps();
        })
        .await
}
