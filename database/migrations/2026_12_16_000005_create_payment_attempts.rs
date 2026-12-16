use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("payment_attempts", |table| {
            table.id();
            table.foreign_id("invoice_id").constrained().cascade_on_delete();
            table.string("merchant_ref").length(60).unique();
            table.integer("attempt");
            table.string("gateway").length(32);
            table.string("reference").length(100).nullable();
            table.unique(["invoice_id", "attempt"]);
            table.unique(["gateway", "reference"]);
        })
        .await
}
