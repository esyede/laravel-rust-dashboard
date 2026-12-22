//! `sql_query` and `describe_tables` for MCP tokens allowed to run SQL. A
//! query must be one plain SELECT that names no secret column or table and
//! calls only common functions; it runs in a transaction that is always
//! rolled back (read-only on Postgres, with a statement timeout). Secrets
//! in the result read `[hidden]`; names, email addresses, phone numbers and
//! IP addresses come back masked.

use std::collections::HashSet;
use std::net::IpAddr;
use std::ops::ControlFlow;
use std::sync::LazyLock;
use std::time::Duration;

use laravel::db::{self, AssertSqlSafe, Driver, Row, Transaction};
use laravel::stream::TryStreamExt;
use regex::Regex;
use serde_json::{Value, json};
use sqlparser::ast::{
    Expr, FunctionArg, FunctionArgExpr, FunctionArguments, ObjectName, Query, Select, SelectItem, SetExpr, Statement,
    TableFactor, Value as SqlValue, Visit, Visitor,
};
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect};
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer, Whitespace};

use crate::services::mcp::{Refusal, limit, mask_ip};

const MAX_SQL: usize = 4000;
const MAX_TEXT: usize = 1000;
const TIMEOUT: Duration = Duration::from_secs(5);
const HIDDEN: &str = "[hidden]";

/// Tables whose rows are credentials or opaque state, never readable.
const HIDDEN_TABLES: [&str; 3] = ["sessions", "cache", "cache_locks"];

/// Columns a query may not name: their values grant access or carry
/// what the other tools also leave out.
const SECRET_COLUMNS: [&str; 9] = [
    "token_hash",
    "revoke_token_hash",
    "totp_secret",
    "recovery_codes",
    "credential",
    "payload",
    "pay_code",
    "checkout_url",
    "qr_url",
];

/// Statement words that have no place in a read.
const WRITE_WORDS: [&str; 21] = [
    "insert", "update", "delete", "merge", "drop", "alter", "create", "grant", "revoke", "copy", "call", "set", "lock",
    "into", "outfile", "dumpfile", "attach", "detach", "pragma", "load", "execute",
];

/// The functions a query may call (aggregates, windows, conditionals,
/// text, numbers, dates, JSON); anything else (file access, running SQL
/// from a string, sleeping, settings) is refused.
const FUNCTIONS: &str = "count sum avg min max string_agg group_concat bool_and bool_or every row_number rank dense_rank ntile \
     lag lead first_value last_value percent_rank cume_dist percentile_cont percentile_disc coalesce nullif \
     ifnull iif if greatest least lower upper length char_length character_length octet_length substr \
     substring trim ltrim rtrim replace concat concat_ws left right lpad rpad instr strpos split_part reverse \
     initcap locate round floor ceil ceiling abs mod power sqrt sign trunc now current_timestamp current_date \
     current_time localtime localtimestamp date time datetime julianday strftime unixepoch date_trunc \
     date_part to_char to_date to_timestamp age date_format year month day dayofmonth dayofweek hour minute \
     week quarter from_unixtime unix_timestamp timestampdiff datediff date_add date_sub curdate last_day \
     str_to_date make_interval json_extract json_unquote json_value json_extract_path_text \
     jsonb_extract_path_text json_array_length jsonb_array_length json_typeof jsonb_typeof json_length \
     json_type typeof";

/// Runs `sql` and answers its columns and rows, masked.
pub async fn query(args: &Value) -> laravel::Result<Result<Value, Refusal>> {
    let sql = args["sql"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .trim_end_matches(';')
        .trim();
    if sql.is_empty() {
        return Ok(Err(Refusal("Give one SELECT query in `sql`.".into())));
    }
    if sql.len() > MAX_SQL {
        return Ok(Err(Refusal(format!("The query is longer than {MAX_SQL} characters."))));
    }
    let connection = db::default_connection()?;
    let driver = connection.driver();
    if let Err(reason) = check(sql, driver) {
        return Ok(Err(Refusal(reason)));
    }
    let max_rows = limit(args, 100, 500) as usize;

    let mut tx = connection.begin().await?;
    if driver == Driver::Postgres {
        tx.query("SET TRANSACTION READ ONLY").statement().await?;
        tx.query(AssertSqlSafe(format!(
            "SET LOCAL statement_timeout = {}",
            TIMEOUT.as_millis()
        )))
        .statement()
        .await?;
    }
    let bounded = bounded(sql, driver);
    let outcome = tokio::time::timeout(TIMEOUT + Duration::from_secs(1), fetch(&mut tx, &bounded, max_rows)).await;
    let Ok(outcome) = outcome else {
        drop(tx);
        return Ok(Err(Refusal(format!(
            "The query ran past {} seconds.",
            TIMEOUT.as_secs()
        ))));
    };
    tx.rollback().await?;

    Ok(match outcome {
        Ok((columns, rows, truncated)) => Ok(json!({
            "columns": columns,
            "rows": rows,
            "row_count": rows.len(),
            "truncated": truncated,
        })),
        Err(error) => Err(Refusal(mask_free_text(&error.to_string()))),
    })
}

/// Every readable table with its columns, and which come back hidden or masked.
pub async fn describe() -> laravel::Result<Result<Value, Refusal>> {
    let connection = db::default_connection()?;
    let sql = match connection.driver() {
        Driver::Postgres => {
            "SELECT table_name, column_name, data_type FROM information_schema.columns \
             WHERE table_schema = current_schema() ORDER BY table_name, ordinal_position"
        }
        Driver::MySql | Driver::MariaDb => {
            "SELECT table_name, column_name, data_type FROM information_schema.columns \
             WHERE table_schema = DATABASE() ORDER BY table_name, ordinal_position"
        }
        Driver::Sqlite => {
            "SELECT m.name AS table_name, p.name AS column_name, p.type AS data_type \
             FROM sqlite_master m JOIN pragma_table_info(m.name) p \
             WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%' ORDER BY m.name, p.cid"
        }
    };
    let mut tables = serde_json::Map::new();
    for row in connection.query(sql).select().await? {
        let table: String = row.try_get(0)?;
        if HIDDEN_TABLES.contains(&table.as_str()) {
            continue;
        }
        let column: String = row.try_get(1)?;
        let kind: String = row.try_get(2)?;
        let key = column.to_lowercase();
        let note = if is_secret(&key) {
            " (hidden)"
        } else if is_personal(&key) {
            " (masked)"
        } else {
            ""
        };
        let entry = tables.entry(table).or_insert_with(|| json!([]));
        if let Some(columns) = entry.as_array_mut() {
            columns.push(Value::String(format!("{column} {}{note}", kind.to_lowercase())));
        }
    }
    Ok(Ok(json!({ "tables": tables })))
}

/// `sql` with the server's own time limit where one can ride along.
fn bounded(sql: &str, driver: Driver) -> String {
    match driver {
        Driver::MariaDb => format!("SET STATEMENT max_statement_time={} FOR {sql}", TIMEOUT.as_secs()),
        Driver::MySql if sql.get(..6).is_some_and(|start| start.eq_ignore_ascii_case("select")) => {
            format!("SELECT /*+ MAX_EXECUTION_TIME({}) */{}", TIMEOUT.as_millis(), &sql[6..])
        }
        _ => sql.to_owned(),
    }
}

async fn fetch(
    tx: &mut Transaction<'_>,
    sql: &str,
    max_rows: usize,
) -> laravel::Result<(Vec<String>, Vec<Vec<Value>>, bool)> {
    let mut cursor = tx.query(AssertSqlSafe(sql.to_owned())).cursor();
    let mut columns: Vec<String> = Vec::new();
    let mut rows = Vec::new();
    while let Some(row) = cursor.try_next().await? {
        if rows.len() == max_rows {
            return Ok((columns, rows, true));
        }
        if columns.is_empty() {
            columns = row.column_names().iter().map(|name| (*name).to_owned()).collect();
        }
        let values = columns
            .iter()
            .enumerate()
            .map(|(index, name)| mask(&name.to_lowercase(), cell(&row, index)))
            .collect();
        rows.push(values);
    }
    Ok((columns, rows, false))
}

/// A column's value as JSON, whatever its database type.
fn cell(row: &Row, index: usize) -> Value {
    use laravel::numeric::Decimal;
    use laravel::time::Timestamp;
    use laravel::time::civil::{Date, DateTime, Time};

    if let Ok(value) = row.try_get::<Option<i64>>(index) {
        return json!(value);
    }
    if let Ok(value) = row.try_get::<Option<f64>>(index) {
        return json!(value);
    }
    if let Ok(value) = row.try_get::<Option<bool>>(index) {
        return json!(value);
    }
    if let Ok(value) = row.try_get::<Option<String>>(index) {
        return json!(value);
    }
    let text = row
        .try_get::<Timestamp>(index)
        .map(|value| value.to_string())
        .or_else(|_| row.try_get::<DateTime>(index).map(|value| value.to_string()))
        .or_else(|_| row.try_get::<Date>(index).map(|value| value.to_string()))
        .or_else(|_| row.try_get::<Time>(index).map(|value| value.to_string()))
        .or_else(|_| row.try_get::<Decimal>(index).map(|value| value.to_string()))
        .or_else(|_| {
            row.try_get::<Vec<u8>>(index)
                .map(|bytes| format!("<{} bytes>", bytes.len()))
        });
    Value::String(text.unwrap_or_else(|_| "<unsupported type>".into()))
}

/// Why `sql` may not run, if it may not.
fn check(sql: &str, driver: Driver) -> Result<(), String> {
    let dialect: Box<dyn Dialect> = match driver {
        Driver::Postgres => Box::new(PostgreSqlDialect {}),
        Driver::MySql | Driver::MariaDb => Box::new(MySqlDialect {}),
        Driver::Sqlite => Box::new(SQLiteDialect {}),
    };
    if sql.to_lowercase().contains("u&") {
        return Err("Unicode-escaped names are not allowed.".into());
    }
    let tokens = Tokenizer::new(dialect.as_ref(), sql)
        .tokenize()
        .map_err(|error| format!("The query could not be read: {error}"))?;
    for token in &tokens {
        match token {
            Token::Whitespace(Whitespace::SingleLineComment { .. } | Whitespace::MultiLineComment(_)) => {
                return Err("Comments are not allowed.".into());
            }
            Token::Placeholder(_) | Token::AtSign => return Err("Variables and placeholders are not allowed.".into()),
            Token::Word(word) => check_word(&word.value, word.quote_style.is_none())?,
            // MySQL reads "x" as a name under ANSI_QUOTES...
            Token::DoubleQuotedString(text) => check_word(text, false)?,
            _ => {}
        }
    }

    let statements =
        Parser::parse_sql(dialect.as_ref(), sql).map_err(|error| format!("The query could not be read: {error}"))?;
    let [Statement::Query(query)] = statements.as_slice() else {
        return Err("Send exactly one SELECT statement.".into());
    };
    let mut names = Relations::default();
    let _ = query.visit(&mut names);
    let mut rules = Rules { relations: names.0 };
    match query.visit(&mut rules) {
        ControlFlow::Break(reason) => Err(reason),
        ControlFlow::Continue(()) => Ok(()),
    }
}

fn check_word(value: &str, unquoted: bool) -> Result<(), String> {
    let word = value.to_lowercase();
    if word.starts_with('@') {
        return Err("Variables and placeholders are not allowed.".into());
    }
    if unquoted && WRITE_WORDS.contains(&word.as_str()) {
        return Err(format!("`{value}` is not allowed: only reads run here."));
    }
    if HIDDEN_TABLES.contains(&word.as_str()) {
        return Err(format!("The table `{value}` is not available."));
    }
    let secret = SECRET_COLUMNS.contains(&word.as_str())
        || word.ends_with("_hash")
        || ["password", "secret", "private_key", "api_key"]
            .iter()
            .any(|part| word.contains(part));
    if secret {
        return Err(format!("The column `{value}` holds secrets and is not available."));
    }
    if word.starts_with("pg_") || word == "information_schema" || word == "mysql" || word == "performance_schema" {
        return Err(format!(
            "`{value}` is not available; use describe_tables for the schema."
        ));
    }
    Ok(())
}

/// Every table, CTE and alias name a query mentions.
#[derive(Default)]
struct Relations(HashSet<String>);

impl Visitor for Relations {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        for cte in query.with.iter().flat_map(|with| &with.cte_tables) {
            self.0.insert(cte.alias.name.value.to_lowercase());
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_relation(&mut self, relation: &ObjectName) -> ControlFlow<()> {
        if let Some(name) = relation.0.last().and_then(|part| part.as_ident()) {
            self.0.insert(name.value.to_lowercase());
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        if let TableFactor::Table { alias: Some(alias), .. } | TableFactor::Derived { alias: Some(alias), .. } = factor
        {
            self.0.insert(alias.name.value.to_lowercase());
        }
        ControlFlow::Continue(())
    }
}

/// The shape rules: reads only, no renamed or whole-row secrets, only
/// allowed functions.
struct Rules {
    relations: HashSet<String>,
}

impl Visitor for Rules {
    type Break = String;

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<String> {
        if !query.locks.is_empty() || query.for_clause.is_some() {
            return ControlFlow::Break("Locking clauses are not allowed.".into());
        }
        for cte in query.with.iter().flat_map(|with| &with.cte_tables) {
            if !cte.alias.columns.is_empty() {
                return ControlFlow::Break("Name a CTE's columns inside its SELECT, not after its name.".into());
            }
        }
        if let SetExpr::SetOperation { .. } = query.body.as_ref() {
            if has_wildcard(&query.body) {
                return ControlFlow::Break("UNION, INTERSECT and EXCEPT need their columns listed, not *.".into());
            }
            set_headers(&query.body)?;
        }
        body(&query.body)
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<String> {
        for item in &select.projection {
            let shown = match item {
                SelectItem::UnnamedExpr(Expr::Identifier(_) | Expr::CompoundIdentifier(_)) => continue,
                SelectItem::UnnamedExpr(expr) => expr,
                SelectItem::ExprWithAlias { alias, .. } if is_personal(&alias.value.to_lowercase()) => continue,
                SelectItem::ExprWithAlias { expr, .. } => expr,
                _ => continue,
            };
            if exposes_person(shown) {
                return ControlFlow::Break(format!(
                    "`{shown}` shows a name, phone number, email or IP address under another column name: \
                     alias it as one (such as `AS name` or `AS email`) so it stays masked."
                ));
            }
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<String> {
        let alias = match factor {
            TableFactor::Table { name, alias, args, .. } => {
                if args.is_some() {
                    return ControlFlow::Break("Table functions are not allowed.".into());
                }
                if name.0.len() > 1 {
                    return ControlFlow::Break(format!("Use the table's own name, not `{name}`."));
                }
                alias
            }
            TableFactor::Derived { alias, .. } => alias,
            TableFactor::NestedJoin { alias, .. } => alias,
            _ => return ControlFlow::Break("Only tables, subqueries and joins may follow FROM.".into()),
        };
        if alias.as_ref().is_some_and(|alias| !alias.columns.is_empty()) {
            return ControlFlow::Break("Name columns inside the SELECT, not in the alias.".into());
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<String> {
        match expr {
            Expr::Wildcard(_) | Expr::QualifiedWildcard(..) => {
                ControlFlow::Break("* may only stand alone in a SELECT list.".into())
            }
            Expr::Identifier(ident) if self.relations.contains(&ident.value.to_lowercase()) => {
                ControlFlow::Break(format!("`{}` names a table: select its columns instead.", ident.value))
            }
            Expr::Function(function) => {
                let name = match function.name.0.as_slice() {
                    [part] => part.as_ident().map(|ident| ident.value.to_lowercase()),
                    _ => None,
                };
                let Some(name) = name.filter(|name| FUNCTIONS.split_whitespace().any(|allowed| allowed == name)) else {
                    return ControlFlow::Break(format!("The function `{}` is not allowed.", function.name));
                };
                if let FunctionArguments::List(list) = &function.args {
                    for arg in &list.args {
                        let arg = match arg {
                            FunctionArg::Named { arg, .. } | FunctionArg::ExprNamed { arg, .. } => arg,
                            FunctionArg::Unnamed(arg) => arg,
                        };
                        match arg {
                            FunctionArgExpr::Wildcard if name == "count" => {}
                            FunctionArgExpr::Expr(_) => {}
                            _ => return ControlFlow::Break(format!("`{name}` takes columns, not *.")),
                        }
                    }
                }
                ControlFlow::Continue(())
            }
            _ => ControlFlow::Continue(()),
        }
    }
}

fn body(set: &SetExpr) -> ControlFlow<String> {
    match set {
        SetExpr::Select(select) if select.into.is_some() => ControlFlow::Break("SELECT INTO is not allowed.".into()),
        SetExpr::Select(_) | SetExpr::Query(_) | SetExpr::Values(_) => ControlFlow::Continue(()),
        SetExpr::SetOperation { left, right, .. } => {
            body(left)?;
            body(right)
        }
        _ => ControlFlow::Break("Only SELECT runs here.".into()),
    }
}

/// A set operation's later branches take the first branch's column names,
/// so a name, phone number, email or IP address there must land under such a name.
fn set_headers(set: &SetExpr) -> ControlFlow<String> {
    let mut branches = Vec::new();
    leaves(set, &mut branches);
    let headers: Vec<String> = match branches.first() {
        Some(Some(first)) => first.projection.iter().map(header).collect(),
        _ => Vec::new(),
    };
    for select in branches.iter().skip(1).flatten() {
        for (index, item) in select.projection.iter().enumerate() {
            let expr = match item {
                SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => expr,
                _ => continue,
            };
            let named = headers.get(index).is_some_and(|header| is_personal(header));
            if !named && exposes_person(expr) {
                return ControlFlow::Break(format!(
                    "`{expr}` would show under a column of the first SELECT that is not masked: \
                     put it under the same name there."
                ));
            }
        }
    }
    ControlFlow::Continue(())
}

fn leaves<'a>(set: &'a SetExpr, out: &mut Vec<Option<&'a Select>>) {
    match set {
        SetExpr::Select(select) => out.push(Some(select)),
        SetExpr::Query(query) => leaves(&query.body, out),
        SetExpr::SetOperation { left, right, .. } => {
            leaves(left, out);
            leaves(right, out);
        }
        _ => out.push(None),
    }
}

/// The column name an item gives its value, as far as it can be told.
fn header(item: &SelectItem) -> String {
    match item {
        SelectItem::UnnamedExpr(Expr::Identifier(ident)) => ident.value.to_lowercase(),
        SelectItem::UnnamedExpr(Expr::CompoundIdentifier(parts)) => {
            parts.last().map(|ident| ident.value.to_lowercase()).unwrap_or_default()
        }
        SelectItem::ExprWithAlias { alias, .. } => alias.value.to_lowercase(),
        _ => String::new(),
    }
}

/// Whether `expr` reads a name, phone, email or IP column, or such a key of a JSON column.
fn exposes_person(expr: &Expr) -> bool {
    struct Person;

    impl Visitor for Person {
        type Break = ();

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            let found = match expr {
                Expr::Identifier(ident) => is_personal(&ident.value.to_lowercase()),
                Expr::CompoundIdentifier(parts) => parts
                    .last()
                    .is_some_and(|ident| is_personal(&ident.value.to_lowercase())),
                Expr::Value(literal) => match &literal.value {
                    SqlValue::SingleQuotedString(text) | SqlValue::DoubleQuotedString(text) => text
                        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .any(|part| is_personal(&part.to_lowercase())),
                    _ => false,
                },
                _ => false,
            };
            if found {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }
    }

    expr.visit(&mut Person).is_break()
}

fn has_wildcard(set: &SetExpr) -> bool {
    match set {
        SetExpr::Select(select) => select
            .projection
            .iter()
            .any(|item| matches!(item, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..))),
        SetExpr::Query(query) => has_wildcard(&query.body),
        SetExpr::SetOperation { left, right, .. } => has_wildcard(left) || has_wildcard(right),
        _ => false,
    }
}

fn is_secret(key: &str) -> bool {
    SECRET_COLUMNS.contains(&key)
        || key.ends_with("_hash")
        || [
            "password",
            "secret",
            "token",
            "api_key",
            "apikey",
            "private_key",
            "signature",
            "credential",
        ]
        .iter()
        .any(|part| key.contains(part))
}

fn is_personal(key: &str) -> bool {
    is_name(key) || is_phone(key) || is_email(key) || is_ip(key)
}

fn is_email(key: &str) -> bool {
    key == "email" || key == "recipient" || key.ends_with("_email")
}

fn is_name(key: &str) -> bool {
    key == "name"
        || (key.ends_with("_name")
            && !["plan_name", "payment_name", "group_name", "table_name", "column_name"].contains(&key))
}

fn is_phone(key: &str) -> bool {
    key.contains("phone") || key.contains("msisdn") || key == "mobile"
}

fn is_ip(key: &str) -> bool {
    key == "ip" || key == "ip_address" || key.ends_with("_ip")
}

static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([A-Za-z0-9])[A-Za-z0-9._%+-]*@([A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+)").expect("email pattern")
});

static PHONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\+?62|0)8[0-9]{7,12}$").expect("phone pattern"));

/// `value` as `key` may show it: secrets hidden, personal data masked,
/// JSON masked key by key.
fn mask(key: &str, value: Value) -> Value {
    if is_secret(key) {
        return if value.is_null() {
            value
        } else {
            Value::String(HIDDEN.into())
        };
    }
    match value {
        Value::String(text) => mask_text(key, text),
        Value::Array(items) => Value::Array(items.into_iter().map(|item| mask(key, item)).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(child, item)| {
                    let masked = mask(&child.to_lowercase(), item);
                    (child, masked)
                })
                .collect(),
        ),
        other => other,
    }
}

fn mask_text(key: &str, text: String) -> Value {
    if (text.starts_with('{') || text.starts_with('['))
        && let Ok(parsed) = serde_json::from_str::<Value>(&text)
    {
        return mask(key, parsed);
    }
    let masked = if is_name(key) {
        mask_name(&text)
    } else if is_phone(key) || PHONE.is_match(text.trim()) {
        mask_phone(text.trim())
    } else if text.trim().parse::<IpAddr>().is_ok() {
        mask_ip(text.trim())
    } else if is_ip(key) || (is_email(key) && EMAIL.find(text.trim()).is_none_or(|m| m.as_str() != text.trim())) {
        // An expression changed its shape: nothing here to tell apart.
        mask_name(&text)
    } else {
        mask_free_text(&text)
    };
    Value::String(cut(masked))
}

fn mask_name(text: &str) -> String {
    text.split_whitespace()
        .map(|word| {
            word.chars()
                .next()
                .map(|first| format!("{first}***"))
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn mask_phone(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 6 {
        return "*".repeat(chars.len());
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 2..].iter().collect();
    format!("{head}{}{tail}", "*".repeat(chars.len() - 6))
}

fn mask_free_text(text: &str) -> String {
    EMAIL.replace_all(text, "$1***@$2").into_owned()
}

fn cut(mut text: String) -> String {
    if text.len() > MAX_TEXT {
        let end = (0..=MAX_TEXT).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
        text.truncate(end);
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(sql: &str) -> bool {
        [Driver::Postgres, Driver::MySql, Driver::Sqlite]
            .into_iter()
            .all(|driver| check(sql, driver).is_err())
    }

    #[test]
    fn plain_reads_pass() {
        for sql in [
            "SELECT id, email FROM users WHERE email LIKE '%@example.com' ORDER BY id LIMIT 5",
            "SELECT * FROM users",
            "SELECT u.*, t.name FROM users u JOIN teams t ON t.owner_id = u.id",
            "SELECT status, count(*), sum(amount) FROM invoices GROUP BY status HAVING count(*) > 1",
            "WITH paid AS (SELECT team_id, amount FROM invoices WHERE status = 'paid') SELECT team_id, sum(amount) FROM paid GROUP BY team_id",
            "SELECT id FROM teams WHERE id IN (SELECT team_id FROM team_user) UNION SELECT id FROM teams",
            "SELECT lower(name) AS name, coalesce(paid_at, due_at) FROM invoices",
            "SELECT t.name, count(*) FROM teams t JOIN users u ON u.id = t.owner_id WHERE u.name LIKE 'T%' GROUP BY t.name",
            "SELECT name FROM users UNION SELECT name FROM teams",
            "SELECT id, name FROM users UNION SELECT id, team_name FROM invoices",
        ] {
            for driver in [Driver::Postgres, Driver::MySql, Driver::Sqlite] {
                assert_eq!(check(sql, driver), Ok(()), "{sql} on {driver:?}");
            }
        }
    }

    #[test]
    fn writes_and_side_doors_are_refused() {
        for sql in [
            "DELETE FROM users",
            "UPDATE users SET name = 'x'",
            "SELECT 1; DELETE FROM users",
            "WITH gone AS (DELETE FROM users RETURNING id) SELECT id FROM gone",
            "SELECT id FROM users FOR UPDATE",
            "SELECT id INTO OUTFILE '/tmp/x' FROM users",
            "SELECT * INTO copy FROM users",
            "SELECT pg_read_file('/etc/passwd')",
            "SELECT query_to_xml('select token_hash from api_tokens', true, true, '')",
            "SELECT table_to_xml('sessions', true, true, '')",
            "SELECT load_file('/etc/passwd')",
            "SELECT sleep(100)",
            "SELECT id FROM users /* note */",
            "SELECT id FROM users -- note",
            "SELECT current_setting('server_version')",
            "SELECT * FROM generate_series(1, 10)",
            "SELECT * FROM public.users",
            "SELECT * FROM information_schema.columns",
        ] {
            assert!(refused(sql), "{sql} should be refused");
        }
    }

    #[test]
    fn secrets_cannot_be_named_renamed_or_read_whole() {
        for sql in [
            "SELECT token_hash FROM api_tokens",
            "SELECT \"token_hash\" AS x FROM api_tokens",
            "SELECT substr(totp_secret, 1, 4) FROM users",
            "SELECT id FROM api_tokens WHERE token_hash LIKE 'a%'",
            "SELECT * FROM sessions",
            "SELECT id FROM cache",
            "SELECT row_to_json(u) FROM users u",
            "SELECT u FROM users u",
            "SELECT to_json(u.*) FROM users u",
            "SELECT x.a FROM (SELECT * FROM users) AS x(a, b, c)",
            "WITH x(a, b) AS (SELECT id, name FROM users) SELECT a FROM x",
            "SELECT 1 AS id, 2 AS name UNION ALL SELECT * FROM users",
            "SELECT id FROM users WHERE id = @x",
            "SELECT upper(name) FROM users",
            "SELECT name AS who FROM users",
            "SELECT replace(email, '@', ' ') AS x FROM users",
            "SELECT replace(ip, '.', ' ') AS x FROM user_devices",
            "SELECT concat(name, '') AS label FROM teams",
            "WITH x AS (SELECT name AS n FROM users) SELECT n FROM x",
            "SELECT json_extract(properties, '$.customer_name') AS v FROM activity_logs",
            "SELECT id, 'x' AS label FROM users UNION SELECT id, name FROM teams",
        ] {
            assert!(refused(sql), "{sql} should be refused");
        }
    }

    #[test]
    fn results_hide_secrets_and_mask_people() {
        assert_eq!(mask("token_hash", json!("abc")), json!(HIDDEN));
        assert_eq!(mask("totp_secret", Value::Null), Value::Null);
        assert_eq!(mask("email", json!("taylor@example.com")), json!("t***@example.com"));
        assert_eq!(
            mask("x", json!("mail taylor@example.com now")),
            json!("mail t***@example.com now")
        );
        assert_eq!(mask("name", json!("Taylor Otwell")), json!("T*** O***"));
        assert_eq!(mask("plan_name", json!("Pro")), json!("Pro"));
        assert_eq!(mask("ip", json!("203.0.113.7")), json!("203.0.113.x"));
        assert_eq!(mask("anything", json!("203.0.113.7")), json!("203.0.113.x"));
        assert_eq!(mask("email", json!("taylor example")), json!("t*** e***"));
        assert_eq!(mask("ip", json!("203 0 113 7")), json!("2*** 0*** 1*** 7***"));
        assert_eq!(mask("contact", json!("081234567890")), json!("0812******90"));
        assert_eq!(
            mask(
                "properties",
                json!(
                    "{\"customer_name\":\"Budi\",\"customer_phone\":\"+628123456789\",\"signature\":\"s\",\"amount\":5}"
                )
            ),
            json!({ "customer_name": "B***", "customer_phone": "+628*******89", "signature": HIDDEN, "amount": 5 })
        );
    }
}
