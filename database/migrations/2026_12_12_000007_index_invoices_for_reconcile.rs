use laravel::db::Transaction;

/// The reconcile run looks for open gateway payments every few minutes.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("invoices", |table| {
            table.index(["gateway_status", "gateway_checked_at"]);
        })
        .await
}
