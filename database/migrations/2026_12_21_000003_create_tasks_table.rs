use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tasks", |table| {
            table.id();
            table.foreign_id("team_id").constrained().cascade_on_delete();
            table.string("title").length(200);
            table.text("description").nullable();
            table.string("priority").length(10).default("normal");
            table.foreign_id("assignee_id").nullable().references("users").null_on_delete();
            table.foreign_id("created_by").nullable().references("users").null_on_delete();
            table.date("due_on").nullable();
            // When the assignee was told the task is due (NULL = not yet).
            table.timestamp("due_notified_at").nullable();
            table.timestamp("completed_at").nullable();
            table.foreign_id("completed_by").nullable().references("users").null_on_delete();
            table.timestamps();

            table.index(["team_id", "completed_at"]);
            table.index(["due_on", "due_notified_at"]);
            table.index("assignee_id");
        })
        .await
}
