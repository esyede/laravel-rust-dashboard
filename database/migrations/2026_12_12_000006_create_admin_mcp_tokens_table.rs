use laravel::db::Transaction;

/// Tokens an admin gives an AI client to read the panel's data over MCP.
/// Only the SHA-256 of a token is kept.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("admin_mcp_tokens", |table| {
            table.id();
            table.foreign_id("admin_id");
            table.string("name").length(100);
            table.string("token_hash").length(64).unique();
            table.timestamp("last_used_at").nullable();
            table.timestamp("expires_at");
            table.timestamp("created_at");
            table.index(["admin_id"]);
        })
        .await
}
