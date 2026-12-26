//! A database connection that drops right after a write was sent. A proxy
//! in front of the real server cuts it; SQLite has no connection to lose.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use app::support::sql::write_once;
use laravel::db::{self, col, values};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const MARK: &str = "cut-after-this";
const TABLE: &str = "lost_connection_test";

/// Cuts the connection once the server has answered a message holding
/// `MARK`, without passing the answer on; `armed` allows one cut.
async fn proxy(server: String, armed: Arc<AtomicBool>) -> laravel::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    // A plain socket server: it needs no app context.
    #[allow(clippy::disallowed_methods)]
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let (server, armed) = (server.clone(), Arc::clone(&armed));
            tokio::spawn(async move {
                let mut server = TcpStream::connect(server).await.unwrap();
                let (mut up, mut down) = (vec![0; 65_536], vec![0; 65_536]);
                loop {
                    tokio::select! {
                        read = client.read(&mut up) => {
                            let Ok(n @ 1..) = read else { break };
                            if server.write_all(&up[..n]).await.is_err() { break }
                            let marked = up[..n].windows(MARK.len()).any(|part| part == MARK.as_bytes());
                            if marked && armed.swap(false, Ordering::SeqCst) {
                                let _ = server.read(&mut down).await;
                                tokio::time::sleep(Duration::from_millis(100)).await;
                                break;
                            }
                        }
                        read = server.read(&mut down) => {
                            let Ok(n @ 1..) = read else { break };
                            if client.write_all(&down[..n]).await.is_err() { break }
                        }
                    }
                }
            });
        }
    });
    Ok(port)
}

#[tokio::test]
async fn a_dropped_connection_never_doubles_a_write() -> laravel::Result<()> {
    let Ok(mut url) = url::Url::parse(&std::env::var("DATABASE_URL").unwrap_or_default()) else {
        return Ok(());
    };
    // A database every server has: the tests' own ones are inside a
    // transaction, where the framework never repeats a write.
    let (database, tls) = match url.scheme() {
        "postgres" => ("postgres", "sslmode"),
        "mysql" | "mariadb" => ("mysql", "ssl-mode"),
        _ => return Ok(()),
    };
    let server = format!("{}:{}", url.host_str().unwrap(), url.port().unwrap());
    let armed = Arc::new(AtomicBool::new(false));
    let port = proxy(server, Arc::clone(&armed)).await?;
    url.set_host(Some("127.0.0.1")).unwrap();
    url.set_port(Some(port)).unwrap();
    url.set_path(database);
    // In the clear, so the proxy can see the mark.
    url.query_pairs_mut().append_pair(tls, "disable");

    let app = app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_ENV", "testing"), ("DATABASE_URL", url.as_str())])
        .create();
    app.scope(async || {
        db::query!("DROP TABLE IF EXISTS lost_connection_test")
            .statement()
            .await?;
        db::query!("CREATE TABLE lost_connection_test (name VARCHAR(40), hits INT)")
            .statement()
            .await?;
        let insert = || db::table(TABLE).insert(values! { name: MARK, hits: 0 });
        let rows = async || db::table(TABLE).filter(col("name").eq(MARK)).count().await;

        // The framework's repeat this guards against.
        armed.store(true, Ordering::SeqCst);
        insert().await?;
        assert_eq!(rows().await?, 2, "a bare insert is repeated");
        db::table(TABLE).delete().await?;

        armed.store(true, Ordering::SeqCst);
        let lost = write_once(insert()).await;
        assert!(lost.is_err_and(|error| db::is_lost_connection(&error)));
        assert!(!armed.load(Ordering::SeqCst), "the connection was cut");
        assert_eq!(rows().await?, 0, "the drop undid the insert");
        write_once(insert()).await?;
        assert_eq!(rows().await?, 1);

        // A claim that was cut can be made again.
        let claim = || {
            db::table(TABLE)
                .filter(col("name").eq(MARK) & col("hits").eq(0))
                .increment("hits", 1)
        };
        armed.store(true, Ordering::SeqCst);
        assert!(write_once(claim()).await.is_err());
        assert_eq!(write_once(claim()).await?, 1);
        assert_eq!(write_once(claim()).await?, 0);

        db::query!("DROP TABLE lost_connection_test").statement().await?;
        Ok(())
    })
    .await
}
