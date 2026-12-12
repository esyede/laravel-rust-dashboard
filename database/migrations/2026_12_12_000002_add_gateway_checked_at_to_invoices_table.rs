use laravel::db::Transaction;

/// When the heartbeat last asked the gateway about an open payment, so a
/// lost callback is caught without asking about every invoice every run.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("invoices", |table| {
            table.timestamp("gateway_checked_at").nullable();
        })
        .await
}
