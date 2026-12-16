use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("admins", |table| {
            table.string("access_role").default("platform");
        })
        .await
}
