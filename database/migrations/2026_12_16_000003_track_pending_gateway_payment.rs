use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("invoices", |table| {
            table.string("pending_payment_gateway").length(32).nullable();
            table.string("pending_payment_channel").length(64).nullable();
            table.index(["status", "pending_payment_gateway", "gateway_checked_at"]);
        })
        .await
}
