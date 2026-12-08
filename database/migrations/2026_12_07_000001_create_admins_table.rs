use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("admins", |table| {
            table.id();
            table.string("name").default("");
            table.string("email").unique();
            table.string("locale").default("en");
            table.timestamp("email_verified_at").nullable();
            table.timestamp("last_login_at").nullable();
            table.timestamp("suspended_at").nullable();
            table.text("totp_secret").nullable();
            table.timestamp("totp_confirmed_at").nullable();
            table.jsonb("recovery_codes").nullable();
            table.big_integer("totp_last_step").default(0);
            table.timestamps();
        })
        .await
}
