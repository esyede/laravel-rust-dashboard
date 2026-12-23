use laravel::config::database::{ConnectionConfig, Database, Source};
use laravel::config::{self, Env};
use laravel::db::{AssertSqlSafe, SqlSafeStr};
use url::Url;

use crate::support::preflight::serving;

#[config::section]
fn database(env: &Env) -> Database {
    let mut database = Database::from_env(env);

    database
        .add_connection(
            "postgres",
            ConnectionConfig::new("postgres://postgres@127.0.0.1/laravel"),
        )
        .apply_env(env);

    if env.get::<String>("DATABASE_URL").is_none()
        && let Some(url) = url_from_parts(env, &database.default)
    {
        let name = database.default.clone();
        database.add_connection(name, ConnectionConfig::new(url)).apply_env(env);
    }

    if let Some(connection) = database.connections.get_mut(&database.default) {
        if env.get::<u32>("DB_MAX_CONNECTIONS").is_none()
            && let Some(max) = env.get("DB_MAX_OPEN_CONNS")
        {
            connection.max_connections = max;
        }
        // A process stuck inside a transaction must not hold its locks forever.
        if is_postgres(&connection.source) {
            connection.init_sql.push(SqlSafeStr::into_sql_str(
                "SET idle_in_transaction_session_timeout = 60000",
            ));
        }
        // Requests wait for a long write, such as a restore, instead of failing.
        if matches!(&connection.source, Source::Url(url) if url.starts_with("sqlite")) {
            connection
                .init_sql
                .push(SqlSafeStr::into_sql_str("PRAGMA busy_timeout = 60000"));
        }
        let timeout = env.get::<u64>("DB_STATEMENT_TIMEOUT").unwrap_or(0);
        // Commands (migrations, the worker, the scheduler and the backups it
        // runs) read whole tables and must not be cut off.
        if timeout > 0
            && serving()
            && let Some(sql) = statement_timeout(&connection.source, timeout)
        {
            connection.init_sql.push(AssertSqlSafe(sql).into_sql_str());
        }
    }

    database
}

/// A URL from `DB_HOST`, `DB_PORT`, `DB_DATABASE`, `DB_USERNAME`,
/// `DB_PASSWORD` and `DB_SSLMODE`, for deployments configured that way
/// instead of with `DATABASE_URL`. `DB_CONNECTION` picks the driver
/// (`postgres`, `mysql`, `mariadb` or `sqlite`, where `DB_DATABASE` is the
/// file).
fn url_from_parts(env: &Env, driver: &str) -> Option<String> {
    let host = env.get::<String>("DB_HOST");
    let database = env.get::<String>("DB_DATABASE");
    if host.is_none() && database.is_none() {
        return None;
    }
    let scheme = match driver {
        "postgres" | "postgresql" | "pgsql" => "postgres",
        "mysql" => "mysql",
        "mariadb" => "mariadb",
        "sqlite" => {
            let file = database.unwrap_or_else(|| "storage/app/database.sqlite".into());
            return Some(format!("sqlite://{file}?mode=rwc"));
        }
        _ => return None,
    };
    let mut url = Url::parse(&format!("{scheme}://localhost")).ok()?;
    url.set_host(Some(&host.unwrap_or_else(|| "127.0.0.1".into()))).ok()?;
    url.set_port(env.get("DB_PORT")).ok()?;
    if let Some(username) = env.get::<String>("DB_USERNAME") {
        url.set_username(&username).ok()?;
    }
    if let Some(password) = env.get::<String>("DB_PASSWORD") {
        url.set_password(Some(&password)).ok()?;
    }
    url.set_path(&database.unwrap_or_else(|| "laravel".into()));
    if scheme == "postgres"
        && let Some(mode) = env.get::<String>("DB_SSLMODE")
    {
        url.query_pairs_mut().append_pair("sslmode", &mode);
    }
    Some(url.into())
}

fn is_postgres(source: &Source) -> bool {
    matches!(source, Source::Url(url) if url.starts_with("postgres"))
}

/// SQL that caps one statement at `seconds` on the connection's server:
/// PostgreSQL every statement, MySQL only `SELECT`, MariaDB every statement.
fn statement_timeout(source: &Source, seconds: u64) -> Option<String> {
    let Source::Url(url) = source else {
        return None;
    };
    let scheme = url.split("://").next().unwrap_or_default();
    match scheme {
        "postgres" | "postgresql" => Some(format!("SET statement_timeout = {}", seconds * 1000)),
        // Either URL scheme may reach either server, and each refuses the
        // other's variable: version comments pick the right one.
        "mysql" | "mariadb" => Some(format!(
            "SET @app = 1 /*!50708 , SESSION max_execution_time = {} */ /*M!100101 , SESSION max_statement_time = {seconds} */",
            seconds * 1000
        )),
        _ => None,
    }
}
