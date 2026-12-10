use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use app::mail::ReportRejection;
use app::services::{mail_suppressions, settings};
use laravel::mail::{self, Message};
use laravel::testing::prelude::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// A mail server answering RCPT TO with `rcpt`; it counts the mails it
/// accepts.
async fn server(rcpt: &'static str) -> laravel::Result<(u16, Arc<AtomicUsize>)> {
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
                    "250 queued as 1"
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
