use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // Passwordless (magic links + optional TOTP/passkeys): no password or remember_token.
    tx.schema()
        .create("users", |table| {
            table.id();
            table.string("name").default("");
            table.string("email").unique();
            table.string("locale").default("en");
            table.string("timezone").length(64).default("");
            // No foreign key: teams reference users, and deleting a team clears this column.
            table.foreign_id("current_team_id").nullable().index();
            table.timestamp("email_verified_at").nullable();
            table.timestamp("last_login_at").nullable().index();
            table.timestamp("suspended_at").nullable();
            table.timestamp("terms_accepted_at").nullable();
            table.text("totp_secret").nullable();
            table.timestamp("totp_confirmed_at").nullable();
            table.jsonb("recovery_codes").nullable();
            table.big_integer("totp_last_step").default(0);
            table.timestamp("trial_used_at").nullable();
            table.timestamps();

            table.index("created_at");
        })
        .await?;

    tx.schema()
        .create("sessions", |table| {
            table.string("id").primary();
            table.big_integer("user_id").nullable().index();
            table.string("ip_address").length(45).nullable();
            table.text("user_agent").nullable();
            table.long_text("payload");
            table.timestamp("last_activity").index();
        })
        .await
}
