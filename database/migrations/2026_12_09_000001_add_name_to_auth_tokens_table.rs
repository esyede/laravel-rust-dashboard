use laravel::db::Transaction;

/// A signup link carries the name typed on the register form until the
/// account is made.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("auth_tokens", |table| {
            table.string("name").nullable();
        })
        .await
}
