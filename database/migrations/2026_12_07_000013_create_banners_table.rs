use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("banners", |table| {
            table.id();
            table.string("title").length(150);
            table.string("link_url").length(500).nullable();
            table.string("image_file");
            table.string("image_mime").length(50);
            table.integer("sort_order").default(0);
            table.boolean("is_active").default(true);
            table.timestamps();

            table.index(["is_active", "sort_order"]);
        })
        .await
}
