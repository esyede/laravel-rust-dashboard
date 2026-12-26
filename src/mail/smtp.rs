//! The "smtp" mailer: the connection comes from the panel's Mail settings
//! at each send, so a change saved there applies to the next mail in the
//! web process and the queue worker alike. Port 465 speaks TLS from the
//! start; others must upgrade with STARTTLS, since a relay reached in the
//! clear would expose the password and every sign-in link to the network.
//! Only a server on this machine may go without. A final refusal of an
//! address suppresses it, and the mail is not tried again.

use std::time::Duration;

use laravel::mail::{Email, SentMessage, Transport, TransportOption};
use laravel::task;
use lettre::message::{Mailbox, header::ContentType};
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use serde::{Deserialize, Serialize};

use crate::services::mail_log::{self, Outcome};
use crate::services::mail_suppressions;
use crate::services::settings::Settings;
use crate::support::once::once;

/// lettre's own timeout bounds only the connection; the whole exchange
/// gets `SEND_TIMEOUT`, so a server that stalls cannot hold a worker.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SEND_TIMEOUT: Duration = Duration::from_secs(60);

/// The sender waits for the outcome (the panel's test mail): a refused
/// address is reported as an error. Without it the delivery ends quietly,
/// since sending again cannot help.
#[derive(Serialize, Deserialize)]
pub struct ReportRejection;

impl TransportOption for ReportRejection {
    const NAME: &'static str = "smtp.report_rejection";
}

pub struct SmtpTransport;

fn is_loopback(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// How one delivery ended, short of an error the queue retries.
enum Delivery {
    Sent(SentMessage),
    /// Every recipient is suppressed: nothing was sent.
    Suppressed,
    /// The server refused the addresses for good; they are suppressed.
    Refused(String),
}

impl Transport for SmtpTransport {
    async fn send(&self, email: &Email) -> laravel::Result<SentMessage> {
        // The ID stays the same on every copy of a queued mail.
        Ok(once(email.id(), || attempt(email)).await?.unwrap_or_default())
    }
}

async fn attempt(email: &Email) -> laravel::Result<SentMessage> {
    match deliver(email).await {
        Ok(Delivery::Sent(sent)) => {
            mail_log::record(email, Outcome::Sent).await;
            Ok(sent)
        }
        Ok(Delivery::Suppressed) => {
            mail_log::record(email, Outcome::Suppressed).await;
            Ok(SentMessage::default())
        }
        Ok(Delivery::Refused(refused)) => {
            mail_log::record(email, Outcome::Refused(&refused)).await;
            if email.option::<ReportRejection>()?.is_some() {
                return Err(laravel::Error::msg(refused));
            }
            tracing::warn!("{refused}; the address is suppressed");
            Ok(SentMessage::default())
        }
        Err(error) => {
            mail_log::record(email, Outcome::Failed(&error.to_string())).await;
            Err(error)
        }
    }
}

async fn deliver(email: &Email) -> laravel::Result<Delivery> {
    // Checked again at delivery: an address can be suppressed after the
    // mail was queued, and a retry would only bounce again. The panel's
    // test mail (it reports rejections) goes out anyway.
    if email.option::<ReportRejection>()?.is_none() {
        let mut deliverable = false;
        for to in email.to() {
            deliverable |= !mail_suppressions::suppressed(to.email()).await?;
        }
        if !deliverable {
            tracing::info!("mail not sent: every recipient is suppressed");
            return Ok(Delivery::Suppressed);
        }
    }
    let settings = Settings::load().await?;
    let host = settings.string("mail.host");
    let port = u16::try_from(settings.int("mail.port")).unwrap_or(25);
    let from = Mailbox::new(
        Some(settings.string("mail.from_name")).filter(|name| !name.is_empty()),
        settings
            .string("mail.from_address")
            .parse()
            .map_err(|error| laravel::Error::msg(format!("mail.from_address: {error}")))?,
    );
    let mut transport = if port == 465 {
        AsyncSmtpTransport::<Tokio1Executor>::relay(&host).map_err(smtp_error)?
    } else {
        let tls = TlsParameters::new(host.clone()).map_err(smtp_error)?;
        let tls = if is_loopback(&host) {
            Tls::Opportunistic(tls)
        } else {
            Tls::Required(tls)
        };
        AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&host).tls(tls)
    }
    .port(port)
    .timeout(Some(CONNECT_TIMEOUT))
    .hello_name(lettre::transport::smtp::extension::ClientId::Domain("localhost".into()));
    let username = settings.string("mail.username");
    if !username.is_empty() {
        transport = transport
            .credentials(Credentials::new(username, settings.string("mail.password")))
            .authentication(vec![Mechanism::Plain, Mechanism::Login]);
    }
    let transport = transport.build();

    let recipients: Vec<&str> = email.to().iter().map(|to| to.email()).collect();
    let mut message = Message::builder().from(from).subject(email.subject());
    for to in &recipients {
        message = message.to(to
            .parse()
            .map_err(|error| laravel::Error::msg(format!("recipient {to}: {error}")))?);
    }
    let message = message
        .header(ContentType::TEXT_HTML)
        .body(email.html().unwrap_or_default().to_string())
        .map_err(|error| laravel::Error::msg(format!("mail: {error}")))?;

    let sent = task::timeout(SEND_TIMEOUT, transport.send(message))
        .await
        .map_err(|_| laravel::Error::msg(format!("smtp: no answer from {host}:{port} within 60 seconds")))?;
    match sent {
        Ok(response) => Ok(Delivery::Sent(SentMessage::new(
            response.message().collect::<Vec<_>>().join(" "),
        ))),
        Err(error) => {
            let Some(reason) = rejection(&error) else {
                return Err(smtp_error(error));
            };
            for to in &recipients {
                if let Err(error) = mail_suppressions::add(to, &reason).await {
                    tracing::error!("mail suppression: {error}");
                }
            }
            Ok(Delivery::Refused(format!(
                "smtp: {} rejected: {reason}",
                recipients.join(", ")
            )))
        }
    }
}

fn smtp_error(error: lettre::transport::smtp::Error) -> laravel::Error {
    laravel::Error::msg(format!("smtp: {error}"))
}

/// A mail server's final "no" to an address: 550, 551 or 553 say the
/// mailbox is unknown or unusable, unless the enhanced status puts the blame
/// elsewhere (5.7.x is policy: the sender is blocked, the address is fine).
/// Temporary (4xx) and other errors are retried.
fn rejection(error: &lettre::transport::smtp::Error) -> Option<String> {
    if !error.is_permanent() {
        return None;
    }
    let code = error.status()?;
    let code = u16::from(code);
    if ![550, 551, 553].contains(&code) {
        return None;
    }
    let text = error.to_string();
    let message = text
        .rsplit_once(": ")
        .map_or(text.as_str(), |(_, message)| message)
        .trim()
        .to_string();
    if message.starts_with("5.") && !message.starts_with("5.1.") {
        return None;
    }
    Some(format!("{code} {message}"))
}

#[cfg(test)]
mod tests {
    use super::is_loopback;

    #[test]
    fn only_a_server_on_this_machine_may_skip_tls() {
        for host in ["localhost", "127.0.0.1", "127.0.0.2", "::1", "[::1]"] {
            assert!(is_loopback(host), "{host}");
        }
        for host in ["smtp.example.com", "10.0.0.5", "localhost.evil.test", "0.0.0.0"] {
            assert!(!is_loopback(host), "{host}");
        }
    }
}
