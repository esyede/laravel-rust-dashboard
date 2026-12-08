use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("user_devices", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("browser").length(60);
            table.string("os").length(60);
            table.string("fingerprint").length(130);
            table.text("user_agent");
            table.string("ip").length(64);
            table.string("revoke_token_hash").length(64).nullable().index();
            table.timestamp("last_seen_at").nullable();
            table.timestamp("revoked_at").nullable();
            table.timestamp("trusted_until").nullable();
            table.timestamps();

            table.index("user_id");
        })
        .await
}
