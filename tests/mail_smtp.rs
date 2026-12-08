use app::services::{mail_suppressions, settings};
use laravel::mail::{self, Message};
use laravel::testing::prelude::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// A mail server answering RCPT TO with `rcpt`; it records the commands.
async fn server(rcpt: &'static str) -> laravel::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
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
    Ok(port)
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
    point_mail_at(server("250 OK").await?).await?;
    mail::mailer("smtp").to("taylor@example.com").send(hello()).await?;
    assert!(!mail_suppressions::suppressed("taylor@example.com").await?);
    Ok(())
}

#[laravel::test]
async fn a_final_refusal_suppresses_the_address(_app: Application) -> laravel::Result<()> {
    point_mail_at(server("550 5.1.1 User unknown").await?).await?;
    let sent = mail::mailer("smtp").to("Ghost@Example.com").send(hello()).await;
    assert!(sent.is_err());
    assert!(mail_suppressions::suppressed("ghost@example.com").await?);

    // A retry stops before the server.
    mail::mailer("smtp").to("ghost@example.com").send(hello()).await?;
    Ok(())
}

#[laravel::test]
async fn a_policy_refusal_keeps_the_address(_app: Application) -> laravel::Result<()> {
    point_mail_at(server("550 5.7.1 Sender blocked").await?).await?;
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
