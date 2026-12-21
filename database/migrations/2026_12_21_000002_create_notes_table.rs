use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("notes", |table| {
            table.id();
            table.foreign_id("team_id").constrained().cascade_on_delete();
            table.foreign_id("user_id").nullable().references("users").null_on_delete();
            table.string("title").length(200);
            // Sanitized editor HTML.
            table.text("body");
            table.timestamp("pinned_at").nullable();
            table.foreign_id("updated_by").nullable().references("users").null_on_delete();
            table.timestamps();

            table.index(["team_id", "pinned_at"]);
            table.index(["team_id", "updated_at"]);
        })
        .await
}
