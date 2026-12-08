use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("invoices", |table| {
            table.id();
            table.string("number").length(40).unique();
            table.foreign_id("team_id").constrained().cascade_on_delete();
            table.foreign_id("plan_id");
            table.string("plan_name").length(100);
            table.string("period").length(20);
            table.string("kind").length(20);
            table.string("status").length(20);
            table.big_integer("amount").unsigned();
            table.timestamp("due_at").nullable();
            table.timestamp("paid_at").nullable();
            table.foreign_id("created_by").nullable();
            // The current gateway payment (none until a channel is chosen).
            table.integer("attempts").default(0);
            table.string("gateway").length(30).nullable();
            table.string("gateway_reference").length(100).nullable();
            table.string("gateway_merchant_ref").length(60).nullable();
            table.string("gateway_status").length(20).nullable();
            table.string("payment_method").length(40).nullable();
            table.string("payment_name").length(100).nullable();
            table.string("pay_code").length(100).nullable();
            table.string("checkout_url").length(500).nullable();
            table.string("qr_url").length(500).nullable();
            table.big_integer("fee_customer").unsigned().default(0);
            table.big_integer("total_amount").unsigned().default(0);
            table.text("instructions").nullable();
            table.timestamp("transaction_expires_at").nullable();
            table.timestamps();

            table.unique(["gateway", "gateway_reference"]);
            table.index(["team_id", "status"]);
            table.index(["status", "due_at"]);
        })
        .await
}
