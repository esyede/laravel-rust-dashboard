use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("kyc_submissions", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("status").length(20);
            table.string("document_file");
            table.string("document_mime").length(50);
            table.string("selfie_file");
            table.string("selfie_mime").length(50);
            table.text("rejection_reason").nullable();
            table.foreign_id("reviewed_by").nullable();
            table.timestamp("reviewed_at").nullable();
            table.timestamps();

            // A user's newest submission (their KYC status).
            table.index(["user_id", "id"]);
            table.index("status");
        })
        .await
}
