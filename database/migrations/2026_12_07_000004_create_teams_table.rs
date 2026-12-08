use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("teams", |table| {
            table.id();
            table.string("name");
            table.foreign_id("owner_id").references("users").cascade_on_delete();
            table.timestamps();

            table.index("owner_id");
            table.index("created_at");
        })
        .await
}
