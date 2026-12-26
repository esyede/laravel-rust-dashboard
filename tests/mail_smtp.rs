use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use app::mail::{OnceKey, ReportRejection};
use app::models::MailLog;
use app::services::mail_log;
use app::services::{mail_suppressions, settings};
use laravel::mail::{self, Message};
use laravel::testing::prelude::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// A mail server answering RCPT TO with `rcpt`; it counts the mails it
/// accepts.
async fn server(rcpt: &'static str) -> laravel::Result<(u16, Arc<AtomicUsize>)> {
    server_ending(rcpt, Some("250 queued as 1")).await
}

/// `server` with its answer to the content; `None` hangs up instead.
async fn server_ending(rcpt: &'static str, end: Option<&'static str>) -> laravel::Result<(u16, Arc<AtomicUsize>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&accepted);
    // A plain socket server: it needs no app context.
    #[allow(clippy::disallowed_methods)]
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read).lines();
            let _ = write.write_all(b"220 test ESMTP\r\n").await;
            let mut in_data = false;
            while let Ok(Some(line)) = lines.next_line().await {
                let reply: &str = if in_data {
                    if line != "." {
                        continue;
                    }
                    in_data = false;
                    count.fetch_add(1, Ordering::SeqCst);
                    let Some(end) = end else { break };
                    end
                } else {
                    match line.get(..4).unwrap_or_default().to_ascii_uppercase().as_str() {
                        "EHLO" | "HELO" => "250 test",
                        "MAIL" => "250 OK",
                        "RCPT" => rcpt,
                        "DATA" => {
                            in_data = true;
                            "354 go ahead"
                        }
                        "QUIT" => {
                            let _ = write.write_all(b"221 bye\r\n").await;
                            break;
                        }
                        _ => "250 OK",
                    }
                };
                let _ = write.write_all(format!("{reply}\r\n").as_bytes()).await;
            }
        }
    });
    Ok((port, accepted))
}

async fn point_mail_at(port: u16) -> laravel::Result<()> {
    settings::update(&[
        ("mail.host".into(), "127.0.0.1".into()),
        ("mail.port".into(), port.to_string()),
        ("mail.from_address".into(), "noreply@saas.test".into()),
    ])
    .await?
    .ok();
    Ok(())
}

fn hello() -> Message {
    Message::new().subject("Hello").html("<p>Hi</p>")
}

#[laravel::test]
async fn smtp_delivers_through_the_panel_settings(_app: Application) -> laravel::Result<()> {
    let (port, accepted) = server("250 OK").await?;
    point_mail_at(port).await?;
    mail::mailer("smtp").to("taylor@example.com").send(hello()).await?;
    assert_eq!(accepted.load(Ordering::SeqCst), 1);
    assert!(!mail_suppressions::suppressed("taylor@example.com").await?);
    Ok(())
}

#[laravel::test]
async fn a_final_refusal_suppresses_the_address_and_ends_the_delivery(_app: Application) -> laravel::Result<()> {
    let (port, _) = server("550 5.1.1 User unknown").await?;
    point_mail_at(port).await?;
    // Sending again cannot help: the delivery ends without an error to retry.
    mail::mailer("smtp").to("Ghost@Example.com").send(hello()).await?;
    assert!(mail_suppressions::suppressed("ghost@example.com").await?);

    // A sender waiting for the outcome hears of it.
    let sent = mail::mailer("smtp")
        .to("ghost@example.com")
        .send(hello().with(ReportRejection))
        .await;
    assert!(
        sent.unwrap_err()
            .to_string()
            .contains("rejected: 550 5.1.1 User unknown")
    );
    Ok(())
}

#[laravel::test]
async fn mail_queued_before_a_suppression_is_not_delivered(_app: Application) -> laravel::Result<()> {
    let (port, accepted) = server("250 OK").await?;
    point_mail_at(port).await?;
    mail_suppressions::add("taylor@example.com", "550 5.1.1 User unknown").await?;
    mail::mailer("smtp").to("taylor@example.com").send(hello()).await?;
    assert_eq!(accepted.load(Ordering::SeqCst), 0);

    // The panel's test mail still goes out, to see whether the address works.
    mail::mailer("smtp")
        .to("taylor@example.com")
        .send(hello().with(ReportRejection))
        .await?;
    assert_eq!(accepted.load(Ordering::SeqCst), 1);
    Ok(())
}

#[laravel::test]
async fn a_policy_refusal_keeps_the_address(_app: Application) -> laravel::Result<()> {
    let (port, _) = server("550 5.7.1 Sender blocked").await?;
    point_mail_at(port).await?;
    assert!(
        mail::mailer("smtp")
            .to("taylor@example.com")
            .send(hello())
            .await
            .is_err()
    );
    assert!(!mail_suppressions::suppressed("taylor@example.com").await?);
    Ok(())
}

/// Sends a logged mail to `to` through smtp; answers its log row.
async fn deliver(to: &str) -> laravel::Result<(laravel::Result<()>, MailLog)> {
    let log = mail_log::open("mail.test", to, "Hello", mail_log::status::QUEUED)
        .await
        .expect("logged");
    let id = log.id;
    let sent = mail::mailer("smtp").to(to).send(hello().with(log)).await.map(|_| ());
    Ok((sent, MailLog::find(id).await?.expect("row")))
}

#[laravel::test]
async fn each_delivery_moves_the_mail_log_on(_app: Application) -> laravel::Result<()> {
    let (port, _) = server("250 OK").await?;
    point_mail_at(port).await?;
    let (_, sent) = deliver("taylor@example.com").await?;
    assert_eq!((sent.status.as_str(), sent.attempts), ("sent", 1));
    assert!(sent.sent_at.is_some() && sent.error.is_none());

    let (port, _) = server("550 5.1.1 User unknown").await?;
    point_mail_at(port).await?;
    let (_, refused) = deliver("ghost@example.com").await?;
    assert_eq!(refused.status, "refused");
    assert!(
        refused
            .error
            .as_deref()
            .is_some_and(|error| error.contains("550 5.1.1"))
    );
    let (_, suppressed) = deliver("ghost@example.com").await?;
    assert_eq!(suppressed.status, "suppressed");

    // Nobody listens on the port: the queue will try again.
    let closed = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
    point_mail_at(closed).await?;
    let (sent, failed) = deliver("taylor@example.com").await?;
    assert!(sent.is_err());
    assert_eq!((failed.status.as_str(), failed.attempts), ("failed", 1));
    assert!(failed.error.is_some());
    Ok(())
}

#[laravel::test]
async fn a_mail_the_server_may_have_taken_is_not_sent_again(_app: Application) -> laravel::Result<()> {
    let (port, taken) = server_ending("250 OK", None).await?;
    point_mail_at(port).await?;
    let log = mail_log::open("mail.test", "taylor@example.com", "Hello", mail_log::status::QUEUED)
        .await
        .expect("logged");
    let id = log.id;
    let key = || OnceKey("job".into());
    let send = async |message: Message| mail::mailer("smtp").to("taylor@example.com").send(message).await;
    let first = send(hello().with(log).with(key())).await;
    assert!(first.unwrap_err().to_string().contains("not sent again"));
    let row = MailLog::find(id).await?.expect("row");
    assert_eq!((row.status.as_str(), row.attempts), ("failed", 1));

    // The queue's retry, and a copy with a row of its own.
    send(hello().with(key())).await?;
    let copy = mail_log::open("mail.test", "taylor@example.com", "Hello", mail_log::status::QUEUED)
        .await
        .expect("logged");
    let copy_id = copy.id;
    send(hello().with(copy).with(key())).await?;
    assert_eq!(taken.load(Ordering::SeqCst), 1);
    assert!(MailLog::find(copy_id).await?.is_none());
    assert!(MailLog::find(id).await?.is_some());
    Ok(())
}

#[laravel::test]
async fn a_mail_the_server_turned_down_for_now_is_sent_again(_app: Application) -> laravel::Result<()> {
    let send = async || {
        mail::mailer("smtp")
            .to("taylor@example.com")
            .send(hello().with(OnceKey("job".into())))
            .await
    };
    let (port, _) = server_ending("250 OK", Some("451 try later")).await?;
    point_mail_at(port).await?;
    assert!(send().await.is_err());
    let (port, _) = server("451 greylisted").await?;
    point_mail_at(port).await?;
    assert!(send().await.is_err());

    let (port, taken) = server("250 OK").await?;
    point_mail_at(port).await?;
    send().await?;
    send().await?;
    assert_eq!(taken.load(Ordering::SeqCst), 1);
    Ok(())
}
