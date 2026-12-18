use laravel::db::Transaction;

/// Invoices are the financial record and outlive their team: deleting a team
/// now only clears the link, and the name it was billed under stays.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("invoices", |table| {
            table.drop_foreign(["team_id"]);
        })
        .await?;
    tx.schema()
        .alter("invoices", |table| {
            table.foreign_id("team_id").nullable().change();
            table.string("team_name").length(255).nullable();
        })
        .await?;
    tx.schema()
        .alter("invoices", |table| {
            table.foreign(["team_id"]).references("teams", ["id"]).null_on_delete();
        })
        .await?;
    tx.query("UPDATE invoices SET team_name = (SELECT name FROM teams WHERE teams.id = invoices.team_id)")
        .statement()
        .await?;
    Ok(())
}
