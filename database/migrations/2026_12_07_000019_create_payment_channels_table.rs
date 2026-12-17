use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("payment_channels", |table| {
            table.id();
            table.string("code").length(40).unique();
            table.string("name").length(100);
            table.string("description").length(500).nullable();
            table.enumeration(
                "group_name",
                [
                    "Virtual Account",
                    "Bank Transfer",
                    "QRIS",
                    "E-Wallet",
                    "Convenience Store",
                    "Crypto",
                    "Other",
                ],
            );
            table.string("gateway").length(30);
            table.string("gateway_code").length(60);
            table.big_integer("fee_flat").unsigned().default(0);
            table.string("fee_percent").length(10).default("0");
            // 0 = no minimum / maximum / limit.
            table.big_integer("fee_min").unsigned().default(0);
            table.big_integer("fee_max").unsigned().default(0);
            table.big_integer("min_amount").unsigned().default(0);
            table.big_integer("max_amount").unsigned().default(0);
            // Minutes; 0 = the gateway's default.
            table.integer("expiry_min").default(0);
            table.integer("expiry_max").default(0);
            // An https URL or a data: URL.
            table.text("icon").nullable();
            table.integer("sort_order").default(0);
            table.boolean("is_active").default(true);
            table.timestamps();

            table.index(["is_active", "sort_order"]);
        })
        .await
}
