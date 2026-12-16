//! The database part of a backup: one JSON-lines file per table,
//! `database/<table>.jsonl`, a header of the column names, then a row of
//! values per line. Restore empties every table and writes the rows back,
//! parents before children, in one transaction.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Read, Write};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use laravel::db::AssertSqlSafe;
use laravel::db::{self, Driver, Row, Values};
use laravel::model::create;
use laravel::stream::TryStreamExt;
use laravel::time::Timestamp;

use crate::models::Setting;
use crate::services::backup::RESTORE_SESSION_EPOCH;
use serde_json::{Value, json};

pub const DUMP_FOLDER: &str = "database/";
const RESTORE_PARAMS: usize = 30_000;
const RESTORE_BATCH: usize = 500;
const CREDENTIAL_TABLES: [&str; 4] = ["auth_tokens", "admin_auth_tokens", "api_tokens", "admin_mcp_tokens"];

/// Tables that hold no data worth keeping: the framework's own.
const SKIP: [&str; 10] = [
    "migrations",
    "jobs",
    "job_batches",
    "failed_jobs",
    "cache",
    "cache_locks",
    "sessions",
    "locks",
    "app_instances",
    "backup_health",
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Text,
    Bool,
    Int,
    Float,
    Decimal,
    Time,
    Binary,
    Json,
}

fn kind_of(type_name: &str) -> Kind {
    let name = type_name.to_lowercase();
    let has = |part: &str| name.contains(part);
    if has("bool") || name == "tinyint(1)" {
        Kind::Bool
    } else if has("json") {
        Kind::Json
    } else if has("int") || has("serial") {
        Kind::Int
    } else if has("dec") || has("numeric") || has("money") {
        Kind::Decimal
    } else if has("real") || has("float") || has("double") {
        Kind::Float
    } else if has("timestamp") || has("date") || name == "time" {
        Kind::Time
    } else if has("blob") || has("bytea") || has("binary") {
        Kind::Binary
    } else {
        Kind::Text
    }
}

fn connection() -> laravel::Result<db::Connection> {
    db::default_connection()
}

fn quote(driver: Driver, name: &str) -> String {
    match driver {
        Driver::MySql | Driver::MariaDb => format!("`{}`", name.replace('`', "``")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

/// The driver's name for the manifest.
pub fn driver_name() -> laravel::Result<&'static str> {
    Ok(match connection()?.driver() {
        Driver::Postgres => "postgres",
        Driver::MySql => "mysql",
        Driver::MariaDb => "mariadb",
        _ => "sqlite",
    })
}

/// The tables a backup holds, sorted.
pub async fn tables() -> laravel::Result<Vec<String>> {
    let mut names: Vec<String> = connection()?
        .schema()
        .tables()
        .await?
        .into_iter()
        .map(|table| table.name)
        .filter(|name| !SKIP.contains(&name.as_str()) && !name.starts_with("sqlite_") && !name.starts_with('_'))
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

async fn columns(table: &str) -> laravel::Result<Vec<(String, Kind)>> {
    Ok(connection()?
        .schema()
        .columns(table)
        .await?
        .into_iter()
        .map(|column| {
            let kind = kind_of(&column.type_name);
            (column.name, kind)
        })
        .collect())
}

fn dump_value(row: &Row, index: usize, kind: Kind) -> laravel::Result<Value> {
    Ok(match kind {
        Kind::Bool => match row.try_get::<Option<bool>>(index) {
            Ok(value) => json!(value),
            Err(_) => json!(row.try_get::<Option<i64>>(index)?.map(|value| value != 0)),
        },
        Kind::Int => json!(row.try_get::<Option<i64>>(index)?),
        Kind::Float => json!(row.try_get::<Option<f64>>(index)?),
        Kind::Decimal => match row.try_get::<Option<String>>(index) {
            Ok(value) => json!(value),
            Err(_) => json!(row.try_get::<Option<f64>>(index)?.map(|value| value.to_string())),
        },
        Kind::Time => match row.try_get::<Option<Timestamp>>(index) {
            Ok(value) => json!(value.map(|ts| ts.to_string())),
            Err(_) => json!(row.try_get::<Option<String>>(index)?),
        },
        Kind::Binary => json!(
            row.try_get::<Option<Vec<u8>>>(index)?
                .map(|bytes| STANDARD.encode(bytes))
        ),
        Kind::Json => match row.try_get::<Option<String>>(index) {
            Ok(value) => json!(value),
            Err(_) => json!(row.try_get::<Option<Value>>(index)?.map(|value| value.to_string())),
        },
        Kind::Text => match row.try_get::<Option<String>>(index) {
            Ok(value) => json!(value),
            Err(_) => match row.try_get::<Option<Timestamp>>(index) {
                Ok(value) => json!(value.map(|ts| ts.to_string())),
                Err(_) => json!(row.try_get::<Option<i64>>(index)?),
            },
        },
    })
}

/// Runs `work` against one view of the database, so what it reads across
/// tables belongs together: a child row is never dumped without its parent.
/// MySQL's default REPEATABLE READ and SQLite's transactions already give
/// that view; PostgreSQL needs asking for it.
pub async fn snapshot<T>(work: impl AsyncFnOnce() -> laravel::Result<T>) -> laravel::Result<T> {
    let connection = connection()?;
    let mut work = Some(work);
    let mut refused = false;
    let result = connection
        .transaction(async |_| {
            if connection.driver() == Driver::Postgres
                && let Err(error) = connection
                    .query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                    .statement()
                    .await
            {
                refused = true;
                return Err(error);
            }
            (work.take().expect("runs once"))().await
        })
        .await;
    if !refused {
        return result;
    }
    // Refused inside an outer transaction (the test harness), which
    // already isolates the work.
    if let Err(error) = &result {
        tracing::warn!("backup snapshot: {error}");
    }
    connection
        .transaction(async |_| (work.take().expect("runs once"))().await)
        .await
}

/// Writes every table into the archive; returns the row count per table.
pub async fn dump<W: Write + std::io::Seek>(archive: &mut zip::ZipWriter<W>) -> laravel::Result<BTreeMap<String, i64>> {
    let connection = connection()?;
    let driver = connection.driver();
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut counts = BTreeMap::new();
    for table in tables().await? {
        if CREDENTIAL_TABLES.contains(&table.as_str()) {
            continue;
        }
        let columns = columns(&table).await?;
        let names: Vec<&str> = columns.iter().map(|(name, _)| name.as_str()).collect();
        let list = names
            .iter()
            .map(|name| quote(driver, name))
            .collect::<Vec<_>>()
            .join(", ");
        let mut rows = connection
            .query(AssertSqlSafe(format!("SELECT {list} FROM {}", quote(driver, &table))))
            .cursor();
        archive
            .start_file(format!("{DUMP_FOLDER}{table}.jsonl"), options)
            .map_err(zip_error)?;
        writeln!(archive, "{}", json!({ "columns": names }))?;
        let mut count = 0;
        while let Some(row) = rows.try_next().await? {
            let mut values = Vec::with_capacity(columns.len());
            for (index, (_, kind)) in columns.iter().enumerate() {
                values.push(
                    dump_value(&row, index, *kind)
                        .map_err(|error| laravel::Error::msg(format!("dump {table}: {error}")))?,
                );
            }
            writeln!(archive, "{}", Value::Array(values))?;
            count += 1;
        }
        counts.insert(table, count);
    }
    Ok(counts)
}

pub fn zip_error(error: zip::result::ZipError) -> laravel::Error {
    laravel::Error::msg(format!("zip: {error}"))
}

fn parse_time(text: &str) -> Option<Timestamp> {
    if let Ok(ts) = text.parse::<Timestamp>() {
        return Some(ts);
    }
    for format in ["%Y-%m-%d %H:%M:%S%.f%:z", "%Y-%m-%d %H:%M:%S%:z"] {
        if let Ok(ts) = Timestamp::strptime(format, text) {
            return Some(ts);
        }
    }
    for format in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d",
    ] {
        if let Ok(date) = laravel::time::civil::DateTime::strptime(format, text) {
            return date.in_tz("UTC").ok().map(|zoned| zoned.timestamp());
        }
        if let Ok(date) = laravel::time::civil::Date::strptime(format, text) {
            return date.in_tz("UTC").ok().map(|zoned| zoned.timestamp());
        }
    }
    None
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Sets `column` in `values` from a dumped value.
fn restore_value(values: Values, column: &str, kind: Kind, value: &Value) -> Result<Values, String> {
    if value.is_null() {
        return Ok(match kind {
            Kind::Bool => values.set(column, None::<bool>),
            Kind::Int => values.set(column, None::<i64>),
            Kind::Float => values.set(column, None::<f64>),
            Kind::Time => values.set(column, None::<Timestamp>),
            Kind::Binary => values.set(column, None::<Vec<u8>>),
            Kind::Json => values.set(column, None::<Value>),
            _ => values.set(column, None::<String>),
        });
    }
    let text = text_of(value);
    Ok(match kind {
        Kind::Bool => values.set(
            column,
            match value {
                Value::Bool(flag) => *flag,
                _ => matches!(text.as_str(), "1" | "true" | "t" | "TRUE" | "True"),
            },
        ),
        Kind::Int => values.set(
            column,
            match value {
                Value::Bool(flag) => i64::from(*flag),
                _ => text.parse::<i64>().map_err(|_| format!("not an integer: {text}"))?,
            },
        ),
        Kind::Float => values.set(
            column,
            text.parse::<f64>().map_err(|_| format!("not a number: {text}"))?,
        ),
        Kind::Time => values.set(column, parse_time(&text).ok_or_else(|| format!("not a time: {text}"))?),
        Kind::Binary => values.set(
            column,
            STANDARD.decode(&text).map_err(|_| format!("not base64: {column}"))?,
        ),
        // Bound as JSON: PostgreSQL refuses text for a jsonb column.
        Kind::Json => values.set(
            column,
            serde_json::from_str::<Value>(&text).map_err(|_| format!("not JSON: {column}"))?,
        ),
        Kind::Decimal | Kind::Text => values.set(column, text),
    })
}

/// Parents (by foreign key) before their children.
async fn restore_order(tables: &[String]) -> laravel::Result<Vec<String>> {
    let connection = connection()?;
    let mut parents: HashMap<&str, Vec<String>> = HashMap::new();
    for table in tables {
        for key in connection.schema().foreign_keys(table.as_str()).await? {
            if &key.foreign_table != table && tables.contains(&key.foreign_table) {
                parents.entry(table.as_str()).or_default().push(key.foreign_table);
            }
        }
    }
    let mut ordered = Vec::new();
    let mut state: HashMap<String, u8> = HashMap::new();
    fn visit(
        table: &str,
        parents: &HashMap<&str, Vec<String>>,
        state: &mut HashMap<String, u8>,
        ordered: &mut Vec<String>,
    ) -> laravel::Result<()> {
        match state.get(table) {
            Some(1) => return Err(laravel::Error::msg(format!("foreign keys loop through table {table}"))),
            Some(_) => return Ok(()),
            None => {}
        }
        state.insert(table.to_string(), 1);
        for parent in parents.get(table).into_iter().flatten() {
            visit(parent, parents, state, ordered)?;
        }
        state.insert(table.to_string(), 2);
        ordered.push(table.to_string());
        Ok(())
    }
    for table in tables {
        visit(table, &parents, &mut state, &mut ordered)?;
    }
    Ok(ordered)
}

struct TableDump<'a, R: Read> {
    columns: Vec<String>,
    lines: std::io::Lines<std::io::BufReader<zip::read::ZipFile<'a, R>>>,
}

fn read_dump<'a, R: Read + std::io::Seek>(
    archive: &'a mut zip::ZipArchive<R>,
    table: &str,
) -> laravel::Result<Option<TableDump<'a, R>>> {
    let entry = match archive.by_name(&format!("{DUMP_FOLDER}{table}.jsonl")) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(zip_error(error)),
    };
    let mut lines = std::io::BufReader::new(entry).lines();
    let header: Value = match lines.next() {
        Some(line) => {
            serde_json::from_str(&line?).map_err(|error| laravel::Error::msg(format!("{table} header: {error}")))?
        }
        None => return Err(laravel::Error::msg(format!("{table}: no header"))),
    };
    let columns: Vec<String> = serde_json::from_value(header["columns"].clone())
        .map_err(|error| laravel::Error::msg(format!("{table} header: {error}")))?;
    Ok(Some(TableDump { columns, lines }))
}

/// Replaces every row of the database with the archive's.
pub async fn restore<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
) -> laravel::Result<BTreeMap<String, i64>> {
    let ordered = restore_order(&tables().await?).await?;
    let mut plans = Vec::new();
    for table in &ordered {
        let kinds: HashMap<String, Kind> = columns(table).await?.into_iter().collect();
        plans.push((table.clone(), kinds));
    }
    db::transaction(async |_| {
        for (table, _) in plans.iter().rev() {
            db::table(table.as_str()).delete().await?;
        }
        let mut counts = BTreeMap::new();
        for (table, kinds) in &plans {
            if CREDENTIAL_TABLES.contains(&table.as_str()) {
                continue;
            }
            let Some(TableDump { columns, lines }) = read_dump(archive, table)? else {
                continue;
            };
            let keep = columns.iter().filter(|name| kinds.contains_key(*name)).count().max(1);
            let batch_size = RESTORE_BATCH.min(RESTORE_PARAMS / keep).max(1);
            let mut batch = Vec::with_capacity(batch_size);
            let mut count = 0;
            for (n, line) in lines.enumerate() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                let row: Vec<Value> = serde_json::from_str(&line)
                    .map_err(|error| laravel::Error::msg(format!("{table} row {}: {error}", n + 1)))?;
                let mut values = Values::new();
                for (i, name) in columns.iter().enumerate() {
                    let (Some(kind), Some(value)) = (kinds.get(name), row.get(i)) else {
                        continue;
                    };
                    values = restore_value(values, name, *kind, value)
                        .map_err(|error| laravel::Error::msg(format!("restore {table} row {}: {error}", n + 1)))?;
                }
                batch.push(values);
                count += 1;
                if batch.len() == batch_size {
                    db::table(table.as_str()).insert(std::mem::take(&mut batch)).await?;
                }
            }
            if !batch.is_empty() {
                db::table(table.as_str()).insert(batch).await?;
            }
            counts.insert(table.clone(), count);
        }
        Setting::query()
            .filter(Setting::key.eq(RESTORE_SESSION_EPOCH))
            .delete()
            .await?;
        reset_sequences(&ordered).await?;
        let (epoch, _) = crate::services::auth::generate_token();
        create!(Setting {
            key: RESTORE_SESSION_EPOCH,
            group: "security",
            value: json!(epoch)
        })
        .await?;
        Ok::<_, laravel::Error>(counts)
    })
    .await
}

/// PostgreSQL keeps id counters apart from the rows. A counter never goes
/// back below where it was: an id handed out after the backup could be
/// handed out again, and a session still holding it would sign in to the
/// new account.
async fn reset_sequences(tables: &[String]) -> laravel::Result<()> {
    let connection = connection()?;
    if connection.driver() != Driver::Postgres {
        return Ok(());
    }
    for table in tables {
        for column in connection.schema().columns(table.as_str()).await? {
            if !column.auto_increment {
                continue;
            }
            let (quoted, name) = (quote(Driver::Postgres, table), quote(Driver::Postgres, &column.name));
            connection
                .query(AssertSqlSafe(format!(
                    "SELECT setval({sequence}, GREATEST(COALESCE(MAX({name}), 0) + 1, nextval({sequence})), false) FROM {quoted}",
                    sequence = format_args!(
                        "pg_get_serial_sequence('{}', '{}')",
                        quoted.replace('\'', "''"),
                        column.name.replace('\'', "''")
                    ),
                )))
                .select()
                .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_follow_the_native_type_names() {
        assert_eq!(kind_of("BIGINT"), Kind::Int);
        assert_eq!(kind_of("tinyint(1)"), Kind::Bool);
        assert_eq!(kind_of("boolean"), Kind::Bool);
        assert_eq!(kind_of("timestamp with time zone"), Kind::Time);
        assert_eq!(kind_of("numeric(10,2)"), Kind::Decimal);
        assert_eq!(kind_of("jsonb"), Kind::Json);
        assert_eq!(kind_of("varchar(255)"), Kind::Text);
        assert_eq!(kind_of("bytea"), Kind::Binary);
    }

    #[test]
    fn times_parse_in_the_dumped_layouts() {
        assert!(parse_time("2026-12-08T01:02:03.5Z").is_some());
        assert!(parse_time("2026-12-08 01:02:03").is_some());
        assert!(parse_time("2026-12-08").is_some());
        assert!(parse_time("soon").is_none());
    }
}
