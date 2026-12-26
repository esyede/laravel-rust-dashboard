use std::future::IntoFuture;

use laravel::db::{self, AssertSqlSafe};

/// A JSON column as text, for a substring search. `column` is a column
/// name of ours, never input.
pub fn json_text(column: &'static str) -> laravel::Result<db::Raw> {
    let cast = match db::default_connection()?.driver() {
        db::Driver::MySql | db::Driver::MariaDb => format!("CAST({column} AS CHAR)"),
        _ => format!("CAST({column} AS TEXT)"),
    };
    Ok(db::raw!(AssertSqlSafe(cast)))
}

/// Runs one write in a transaction. Outside one the framework runs a write
/// again when the connection drops, even if the first was committed: an
/// insert or increment then counts twice, and a claim finds its own row
/// taken. Here the drop undoes the write and answers an error.
pub async fn write_once<T>(write: impl IntoFuture<Output = laravel::Result<T>>) -> laravel::Result<T> {
    db::transaction(async |_| write.await).await
}
