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
