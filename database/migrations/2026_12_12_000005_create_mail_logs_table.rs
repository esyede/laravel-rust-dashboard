use laravel::db::Transaction;

/// Every mail the app sends and what became of it, so "the mail never
/// came" has an answer. The body is not kept: it holds sign-in links.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("mail_logs", |table| {
            table.id();
            table.string("template").length(60);
            table.string("recipient").length(255);
            table.string("subject").length(255);
            table.string("status").length(20);
            table.integer("attempts").unsigned().default(0);
            table.string("error").length(500).nullable();
            table.timestamp("sent_at").nullable();
            table.timestamps();
            table.index(["recipient"]);
            table.index(["created_at"]);
        })
        .await
}
