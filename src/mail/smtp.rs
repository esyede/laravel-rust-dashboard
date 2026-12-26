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
use lettre::Message;
use lettre::message::{Mailbox, header::ContentType};
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{AsyncSmtpConnection, TlsParameters};
use lettre::transport::smtp::commands::{Data, Mail, Rcpt};
use lettre::transport::smtp::extension::{ClientId, Extension, MailBodyParameter, MailParameter};
use lettre::transport::smtp::response::Severity;
use serde::{Deserialize, Serialize};

use crate::services::mail_log::{self, Outcome};
use crate::services::mail_suppressions;
use crate::services::settings::Settings;
use crate::support::once::{Run, once};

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

/// Names a mail that may be queued more than once, by a job that ran again:
/// one of the copies is sent.
#[derive(Serialize, Deserialize)]
pub struct OnceKey(pub String);

impl TransportOption for OnceKey {
    const NAME: &'static str = "smtp.once_key";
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
        let key = email.option::<OnceKey>()?.map(|key| key.0);
        let sent = once(key.as_deref().unwrap_or(email.id()), async |run| {
            attempt(email, run).await
        })
        .await?;
        if sent.is_none() {
            mail_log::drop_copy(email).await;
        }
        Ok(sent.unwrap_or_default())
    }
}

async fn attempt(email: &Email, run: &Run) -> laravel::Result<SentMessage> {
    match deliver(email, run).await {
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

async fn deliver(email: &Email, run: &Run) -> laravel::Result<Delivery> {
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
    let recipients: Vec<&str> = email.to().iter().map(|to| to.email()).collect();
    // The same on every try, so a mailbox can tell a repeat.
    let id = format!("<{}@{}>", email.id(), from.email.domain());
    let mut message = Message::builder()
        .from(from)
        .subject(email.subject())
        .message_id(Some(id));
    for to in &recipients {
        message = message.to(to
            .parse()
            .map_err(|error| laravel::Error::msg(format!("recipient {to}: {error}")))?);
    }
    let message = message
        .header(ContentType::TEXT_HTML)
        .body(email.html().unwrap_or_default().to_string())
        .map_err(|error| laravel::Error::msg(format!("mail: {error}")))?;

    let server = Server {
        host: &host,
        port,
        username: settings.string("mail.username"),
        password: settings.string("mail.password"),
    };
    let sent = match task::timeout(SEND_TIMEOUT, transmit(&server, &message, email, run)).await {
        Ok(sent) => sent?,
        Err(_) if run.is_sealed() => return Err(unanswered("no answer in time")),
        Err(_) => {
            return Err(laravel::Error::msg(format!(
                "smtp: no answer from {host}:{port} within 60 seconds"
            )));
        }
    };
    match sent {
        Ok(answer) => Ok(Delivery::Sent(SentMessage::new(answer))),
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

struct Server<'a> {
    host: &'a str,
    port: u16,
    username: String,
    password: String,
}

type Smtp<T> = Result<T, lettre::transport::smtp::Error>;

async fn connect(server: &Server<'_>) -> Smtp<AsyncSmtpConnection> {
    let hello = ClientId::Domain("localhost".into());
    let tls = TlsParameters::new(server.host.to_string())?;
    let implicit = (server.port == 465).then(|| tls.clone());
    let address = (server.host, server.port);
    let mut connection =
        AsyncSmtpConnection::connect_tokio1(address, Some(CONNECT_TIMEOUT), &hello, implicit, None).await?;
    // Fails on a server without STARTTLS, before anything secret is sent.
    if server.port != 465 && (connection.can_starttls() || !is_loopback(server.host)) {
        connection.starttls(tls, &hello).await?;
    }
    if !server.username.is_empty() {
        let credentials = Credentials::new(server.username.clone(), server.password.clone());
        connection
            .auth(&[Mechanism::Plain, Mechanism::Login], &credentials)
            .await?;
    }
    Ok(connection)
}

/// Everything up to the server's go-ahead for the content: a failure here
/// means the mail was not taken.
async fn prepare(server: &Server<'_>, message: &Message, content: &[u8]) -> laravel::Result<Smtp<AsyncSmtpConnection>> {
    let mut connection = match connect(server).await {
        Ok(connection) => connection,
        Err(error) => return Ok(Err(error)),
    };
    let envelope = message.envelope();
    let mut options = Vec::new();
    for (needed, extension, option) in [
        (
            !envelope
                .from()
                .into_iter()
                .chain(envelope.to())
                .all(|address| address.to_string().is_ascii()),
            Extension::SmtpUtfEight,
            MailParameter::SmtpUtfEight,
        ),
        (
            !content.is_ascii(),
            Extension::EightBitMime,
            MailParameter::Body(MailBodyParameter::EightBitMime),
        ),
    ] {
        if needed && !connection.server_info().supports_feature(extension) {
            return Err(laravel::Error::msg(format!("smtp: the server lacks {extension}")));
        }
        if needed {
            options.push(option);
        }
    }
    let asked = async {
        connection.command(Mail::new(envelope.from().cloned(), options)).await?;
        for to in envelope.to() {
            connection.command(Rcpt::new(to.clone(), Vec::new())).await?;
        }
        connection.command(Data).await
    }
    .await;
    match asked {
        Ok(answer) if answer.code().severity == Severity::PositiveIntermediate => Ok(Ok(connection)),
        Ok(answer) => Err(laravel::Error::msg(format!(
            "smtp: unexpected answer {} to DATA",
            answer.code()
        ))),
        Err(error) => {
            connection.abort().await;
            Ok(Err(error))
        }
    }
}

/// Hands the mail to the server. The run is sealed right before the
/// content goes out: from then until the server answers, nobody can tell
/// whether it took the mail, and it is not sent again.
async fn transmit(server: &Server<'_>, message: &Message, email: &Email, run: &Run) -> laravel::Result<Smtp<String>> {
    let content = message.formatted();
    let mut connection = match prepare(server, message, &content).await? {
        Ok(connection) => connection,
        Err(error) => return Ok(Err(error)),
    };
    mail_log::handing_over(email, UNANSWERED).await;
    run.seal().await?;
    match connection.message(&content).await {
        Ok(answer) if answer.code().severity == Severity::PositiveCompletion => {
            // Taken: a slow goodbye changes nothing.
            let _ = task::timeout(Duration::from_secs(2), connection.abort()).await;
            Ok(Ok(answer.message().collect::<Vec<_>>().join(" ")))
        }
        Ok(answer) => Err(unanswered(&format!("unexpected answer {}", answer.code()))),
        // The server said no: it does not have the mail.
        Err(error) if error.status().is_some() => {
            run.unseal().await?;
            Ok(Err(error))
        }
        Err(error) => Err(unanswered(&error.to_string())),
    }
}

const UNANSWERED: &str = "smtp: handed to the mail server, which did not confirm it; \
                          it may have been delivered, so it is not sent again";

fn unanswered(reason: &str) -> laravel::Error {
    laravel::Error::msg(format!("{UNANSWERED} ({reason})"))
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
