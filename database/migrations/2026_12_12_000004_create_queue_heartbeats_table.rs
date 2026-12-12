use laravel::db::Transaction;

/// The last test job sent to each queue and when a worker ran it: a queue
/// whose test job waits too long has no worker, or one too far behind.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("queue_heartbeats", |table| {
            table.id();
            table.string("connection").length(60);
            table.string("queue").length(100);
            table.timestamp("sent_at");
            table.timestamp("seen_at").nullable();
            table.unique(["connection", "queue"]);
        })
        .await
}
