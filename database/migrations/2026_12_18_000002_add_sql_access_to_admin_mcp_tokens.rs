use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("admin_mcp_tokens", |table| {
            table.boolean("sql_access").default(false);
        })
        .await
}
