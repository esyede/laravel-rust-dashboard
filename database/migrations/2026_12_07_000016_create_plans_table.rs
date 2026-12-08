use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("plans", |table| {
            table.id();
            table.string("code").length(50).unique();
            table.string("name").length(100);
            table.string("description").length(500).nullable();
            // IDR; 0 = not sold for that period.
            table.big_integer("price_monthly").unsigned().default(0);
            table.big_integer("price_yearly").unsigned().default(0);
            // JSON text: {"limits":{..},"allows":{..}}
            table.text("entitlements").nullable();
            table.integer("sort_order").default(0);
            table.boolean("is_active").default(true);
            table.boolean("is_default").default(false);
            table.timestamps();
        })
        .await
}
