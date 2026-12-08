use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Exactly one of `user_id` and `admin_id` is set.
    tx.schema()
        .create("passkeys", |table| {
            table.id();
            table.foreign_id("user_id").nullable().constrained().cascade_on_delete();
            table.foreign_id("admin_id").nullable().constrained().cascade_on_delete();
            table.string("name").length(100);
            table.string("credential_id").length(255).unique();
            table.text("credential");
            table.timestamp("last_used_at").nullable();
            table.timestamps();

            table.index("user_id");
            table.index("admin_id");
        })
        .await
}
