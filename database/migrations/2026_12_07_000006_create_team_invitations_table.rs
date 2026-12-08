use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("team_invitations", |table| {
            table.id();
            table.foreign_id("team_id").constrained().cascade_on_delete();
            table.string("email");
            table.string("role").length(20);
            table.string("token_hash").unique();
            table.foreign_id("invited_by").references("users").cascade_on_delete();
            table.timestamp("expires_at");
            table.timestamp("accepted_at").nullable();
            table.timestamps();

            table.index("team_id");
            table.index("email");
            table.index("invited_by");
        })
        .await
}
