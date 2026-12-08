use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("subscriptions", |table| {
            table.id();
            table.foreign_id("team_id").unique().constrained().cascade_on_delete();
            table.foreign_id("plan_id").constrained();
            table.string("period").length(20);
            table.timestamp("starts_at").nullable();
            table.timestamp("ends_at").nullable().index();
            table.boolean("cancel_at_period_end").default(false);
            table.foreign_id("next_plan_id").nullable();
            table.string("next_period").length(20).nullable();
            table.timestamp("canceled_at").nullable();
            table.timestamp("trial_used_at").nullable();
            table.integer("reminder_stage").default(0);
            table.timestamp("ended_notified_at").nullable();
            table.timestamps();

            table.index("plan_id");
            table.index("updated_at");
        })
        .await
}
