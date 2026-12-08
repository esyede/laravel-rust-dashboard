use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("admin_auth_tokens", |table| {
            table.id();
            table.foreign_id("admin_id").nullable().constrained().cascade_on_delete();
            table.string("email");
            table.string("token_hash").unique();
            table.timestamp("expires_at").index();
            table.timestamp("used_at").nullable();
            table.timestamp("created_at");

            table.index("admin_id");
        })
        .await
}
