use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("billing_mail_outbox", |table| {
            table.id();
            table.foreign_id("invoice_id").unique().constrained().cascade_on_delete();
            table.string("recipient");
            table.string("locale").length(10);
            table.json("data");
            table.big_integer("available_at").index();
        })
        .await
}
