use laravel::db::sqlx::AssertSqlSafe;
use laravel::db::{AnyConnection, Driver};

/// MySQL and MariaDB tables take the database's default character set,
/// which is often latin1: names, news and invoice instructions with an
/// emoji or an arrow then fail to save. Everything becomes utf8mb4.
/// Safe to run again; other engines are always UTF-8.
pub async fn migrate(db: &AnyConnection) -> laravel::Result<()> {
    if !matches!(db.driver(), Driver::MySql | Driver::MariaDb) {
        return Ok(());
    }
    // ALTER DATABASE and ALTER TABLE … CONVERT are not prepared-statement
    // commands on MySQL 8: they are sent as written.
    db.query("ALTER DATABASE CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci")
        .unprepared()
        .await?;
    let rows = db
        .query(
            "SELECT table_name FROM information_schema.tables \
             WHERE table_schema = DATABASE() AND table_type = 'BASE TABLE' \
             AND table_collation NOT LIKE 'utf8mb4%'",
        )
        .select()
        .await?;
    for row in rows {
        let table: String = row.try_get(0)?;
        let sql = format!(
            "ALTER TABLE `{}` CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
            table.replace('`', "``")
        );
        db.query(AssertSqlSafe(sql)).unprepared().await?;
    }
    Ok(())
}
