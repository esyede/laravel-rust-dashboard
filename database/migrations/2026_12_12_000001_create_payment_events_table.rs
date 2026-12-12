use laravel::db::Transaction;

/// Every word from a payment gateway about an invoice (callbacks, status
/// checks) and what billing did with it, so a payment dispute can be traced.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("payment_events", |table| {
            table.id();
            table.string("gateway").length(30);
            table.string("source").length(20);
            table.foreign_id("invoice_id").nullable();
            table.string("reference").length(100).nullable();
            table.string("merchant_ref").length(60).nullable();
            table.string("status").length(20).nullable();
            table.big_integer("total_amount").unsigned().default(0);
            table.string("outcome").length(30);
            table.string("message").length(255).nullable();
            table.string("ip").length(45).nullable();
            table.text("payload").nullable();
            table.timestamp("created_at");
            table.index(["invoice_id"]);
            table.index(["created_at"]);
        })
        .await
}
