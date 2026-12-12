//! The "dev" mailer: stores each email as an HTML file in `storage/mail`
//! so magic links can be opened locally.

use std::path::{Path, PathBuf};

use laravel::mail::{Email, SentMessage, Transport};

use crate::services::mail_log::{self, Outcome};

pub struct DevMailTransport {
    pub dir: PathBuf,
}

impl Transport for DevMailTransport {
    async fn send(&self, email: &Email) -> laravel::Result<SentMessage> {
        let to: Vec<String> = email.to().iter().map(ToString::to_string).collect();
        let stored = store(
            &self.dir,
            &to.join(","),
            email.subject(),
            email.html().unwrap_or_default(),
        );
        match &stored {
            Ok(path) => {
                tracing::info!(path = %path.display(), "dev mail stored");
                mail_log::record(email, Outcome::Sent).await;
            }
            Err(error) => mail_log::record(email, Outcome::Failed(&error.to_string())).await,
        }
        Ok(SentMessage::new(stored?.display().to_string()))
    }
}

fn store(dir: &Path, to: &str, subject: &str, html: &str) -> laravel::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let stamp = laravel::now().strftime("%Y-%m-%d_%H-%M-%S").to_string();
    let base = format!("{stamp}_{}_{}", slug(to), slug(subject));
    let mut path = dir.join(format!("{base}.html"));
    let mut n = 2;
    while path.is_file() {
        path = dir.join(format!("{base}-{n}.html"));
        n += 1;
    }
    std::fs::write(&path, html)?;
    Ok(path)
}

fn slug(s: &str) -> String {
    let mapped: String = s
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                '-'
            }
        })
        .collect();
    mapped.trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_addresses_and_subjects() {
        assert_eq!(slug("Demo@SaaS.test"), "demo-saas-test");
        assert_eq!(slug("  Your login link! "), "your-login-link");
    }
}
