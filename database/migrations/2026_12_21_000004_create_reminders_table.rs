use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("reminders", |table| {
            table.id();
            table.foreign_id("team_id").constrained().cascade_on_delete();
            table.foreign_id("user_id").nullable().references("users").null_on_delete();
            table.string("title").length(200);
            table.string("note").length(1000).nullable();
            // `me` (the author) or `team` (every member).
            table.string("audience").length(10);
            // `once`, `daily`, `weekly` or `monthly`.
            table.string("frequency").length(10);
            // Repeats follow the wall clock of this zone across DST changes.
            table.string("timezone").length(64);
            // The first occurrence; repeats count from it so the 31st stays the 31st.
            table.timestamp("starts_at");
            // NULL once a one-off reminder went out or it was stopped.
            table.timestamp("next_run_at").nullable();
            table.timestamp("last_sent_at").nullable();
            table.timestamps();

            table.index(["team_id", "next_run_at"]);
            table.index("next_run_at");
        })
        .await
}
