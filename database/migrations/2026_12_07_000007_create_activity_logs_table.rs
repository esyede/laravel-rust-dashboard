use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Append-only audit trail (§5); `category` is the part of `action` before its first dot.
    tx.schema()
        .create("activity_logs", |table| {
            table.id();
            table.string("actor_type");
            table.foreign_id("actor_id").nullable();
            table.foreign_id("team_id").nullable();
            table.string("action");
            table.string("category").length(50).default("");
            table.string("subject_type").nullable();
            table.foreign_id("subject_id").nullable();
            table.jsonb("properties").nullable();
            table.string("ip").default("");
            table.string("user_agent").default("");
            table.timestamp("created_at");

            table.index(["actor_type", "actor_id"]);
            table.index(["actor_type", "id"]);
            table.index("action");
            table.index(["action", "created_at"]);
            table.index(["category", "id"]);
            table.index(["team_id", "id"]);
            table.index(["team_id", "created_at"]);
            table.index(["team_id", "category", "id"]);
            table.index(["subject_type", "subject_id"]);
            table.index(["created_at", "id"]);
        })
        .await
}
