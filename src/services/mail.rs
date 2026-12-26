//! Transactional mail from file templates:
//! `resources/views/mail/templates/{key}.{locale}.tmpl`, first line
//! `Subject: …`, `{{placeholder}}` values whitelisted per key.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::services::mail_log;
use crate::services::settings::Settings;

use laravel::mail::{self, Message};
use laravel::prelude::*;
use regex::Regex;

const PLACEHOLDERS: &[(&str, &[&str])] = &[
    ("auth.magic_link", &["app", "link", "minutes"]),
    ("auth.signup", &["app", "link", "minutes"]),
    ("auth.email_change", &["app", "link", "minutes"]),
    ("auth.email_changed", &["app", "email"]),
    ("admin.magic_link", &["app", "link", "minutes"]),
    ("invite.member", &["app", "team", "email", "link"]),
    ("account.deleted", &["app"]),
    ("auth.new_device", &["app", "device", "ip", "time", "link"]),
    (
        "billing.reminder",
        &["app", "team", "plan", "days", "date", "amount", "link"],
    ),
    (
        "billing.paid",
        &["app", "team", "plan", "number", "amount", "date", "link"],
    ),
    ("apps.reminder", &["app", "team", "title", "note", "link"]),
    ("mail.test", &["app"]),
    ("admin.alert_failed_jobs", &["app", "count", "link"]),
    ("admin.alert_queue_stuck", &["app", "count", "link"]),
    ("admin.alert_payments_refused", &["app", "count", "link"]),
    ("admin.alert_backup_unhealthy", &["app", "link"]),
];

fn placeholder() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{\{\s*([a-zA-Z0-9_]+)\s*\}\}").unwrap())
}

/// (subject, body) of a template, falling back to English.
fn read_template(key: &str, locale: &str) -> laravel::Result<(String, String)> {
    for loc in [locale, "en"] {
        let path = laravel::config()
            .app
            .resource_path(format!("views/mail/templates/{key}.{loc}.tmpl"));
        if let Ok(raw) = std::fs::read_to_string(&path)
            && let Some((first, body)) = raw.split_once('\n')
            && let Some(subject) = first.strip_prefix("Subject: ")
        {
            return Ok((subject.trim().to_string(), body.trim().to_string()));
        }
    }
    Err(laravel::Error::msg(format!(
        "mail template {key}.{locale} is missing or malformed"
    )))
}

fn fill(key: &str, text: &str, data: &HashMap<&str, String>, escape: bool) -> String {
    let allowed = PLACEHOLDERS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, p)| *p)
        .unwrap_or(&[]);
    placeholder()
        .replace_all(text, |caps: &regex::Captures| {
            let name = &caps[1];
            if !allowed.contains(&name) {
                tracing::warn!(template = key, placeholder = name, "unknown mail placeholder");
                return String::new();
            }
            let value = data.get(name).cloned().unwrap_or_default();
            if escape { html_escape(&value) } else { value }
        })
        .into_owned()
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&#34;")
        .replace('\'', "&#39;")
}

/// Renders the subject and the full HTML (layout included).
pub fn render(key: &str, locale: &str, app_name: &str, data: &[(&str, String)]) -> laravel::Result<(String, String)> {
    let mut data: HashMap<&str, String> = data.iter().cloned().collect();
    let app_name = app_name.to_string();
    data.entry("app").or_insert_with(|| app_name.clone());
    let (subject, body) = read_template(key, locale)?;
    let subject = fill(key, &subject, &data, false);
    let body = fill(key, &body, &data, true);
    let html = view(
        "mail.layout",
        data! { subject => &subject, app_name => &app_name, content => &body },
    )
    .render()?
    .into_string();
    Ok((subject, html))
}

/// Renders now (template errors fail fast) and queues the delivery.
pub async fn send(key: &str, locale: &str, to: &str, data: &[(&str, String)]) -> laravel::Result<()> {
    queue(key, locale, to, data, None).await
}

/// `send` for a job that may run again: of the mails queued under one
/// `once_key`, one is delivered.
pub async fn send_once(
    once_key: String,
    key: &str,
    locale: &str,
    to: &str,
    data: &[(&str, String)],
) -> laravel::Result<()> {
    queue(key, locale, to, data, Some(once_key)).await
}

async fn queue(
    key: &str,
    locale: &str,
    to: &str,
    data: &[(&str, String)],
    once_key: Option<String>,
) -> laravel::Result<()> {
    // The mail server refused this address for good: sending again only
    // bounces.
    let suppressed = crate::services::mail_suppressions::suppressed(to).await?;
    let settings = Settings::load().await?;
    // Locked to one language: every mail in it, whatever the recipient chose.
    let locale = settings.locked_locale().unwrap_or_else(|| locale.to_string());
    let (subject, html) = render(key, &locale, &settings.string("app.name"), data)?;
    if suppressed {
        tracing::info!("mail {key} not sent: {to} is suppressed");
        mail_log::open(key, to, &subject, mail_log::status::SUPPRESSED).await;
        return Ok(());
    }
    let log = mail_log::open(key, to, &subject, mail_log::status::QUEUED).await;
    let id = log.as_ref().map(|log| mail_log::Logged { id: log.id });
    let mut message = logged(Message::new().subject(subject).html(html), log);
    if let Some(once_key) = once_key {
        message = message.with(crate::mail::OnceKey(once_key));
    }
    let queued = mail::to(to).queue(message).await;
    if let Err(error) = &queued {
        mail_log::fail(id.as_ref(), &error.to_string()).await;
    }
    queued?;
    Ok(())
}

/// Renders and delivers at once, reporting the transport's error (the
/// panel's test mail).
pub async fn send_now(key: &str, locale: &str, to: &str, data: &[(&str, String)]) -> laravel::Result<()> {
    let settings = Settings::load().await?;
    // Locked to one language: every mail in it, whatever the recipient chose.
    let locale = settings.locked_locale().unwrap_or_else(|| locale.to_string());
    let (subject, html) = render(key, &locale, &settings.string("app.name"), data)?;
    let log = mail_log::open(key, to, &subject, mail_log::status::QUEUED).await;
    let message = Message::new()
        .subject(subject)
        .html(html)
        .with(crate::mail::ReportRejection);
    mail::to(to).send(logged(message, log)).await?;
    Ok(())
}

fn logged(message: Message, log: Option<mail_log::Logged>) -> Message {
    match log {
        Some(log) => message.with(log),
        None => message,
    }
}
