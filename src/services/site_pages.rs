use serde::{Deserialize, Serialize};

use crate::services::{content, settings::Settings};
use crate::support::lang;

pub const FAQ_VISIBLE: &str = "site.faq_visible";
pub const CONTENT_LIMIT: usize = 48_000;

#[derive(Deserialize, Serialize)]
pub struct Question {
    pub question: String,
    pub answer: String,
}

pub fn questions(settings: &Settings, locale: &str) -> Vec<Question> {
    let raw = settings.string(&format!("site.faq.{locale}"));
    if let Ok(rows) = serde_json::from_str(&raw) {
        return rows;
    }
    let mut keys = vec!["signin", "teams", "link", "role"];
    for feature in ["invitations", "billing"] {
        if settings.feature(feature) {
            keys.push(feature);
        }
    }
    keys.into_iter()
        .map(|key| Question {
            question: lang::get(locale, &format!("site.faq.{key}.question")),
            answer: lang::get(locale, &format!("site.faq.{key}.answer")),
        })
        .collect()
}

pub fn normalize_questions(raw: &str) -> Option<String> {
    if raw.len() > CONTENT_LIMIT {
        return None;
    }
    let mut rows: Vec<Question> = serde_json::from_str(raw).ok()?;
    if !(1..=20).contains(&rows.len()) {
        return None;
    }
    for row in &mut rows {
        row.question = row.question.trim().to_owned();
        row.answer = row.answer.trim().to_owned();
        if !(1..=200).contains(&row.question.chars().count()) || !(1..=1500).contains(&row.answer.chars().count()) {
            return None;
        }
    }
    serde_json::to_string(&rows)
        .ok()
        .filter(|json| json.len() <= CONTENT_LIMIT)
}

pub fn terms(settings: &Settings, locale: &str) -> String {
    let stored = settings.string(&format!("site.terms.{locale}"));
    if !stored.is_empty() {
        return content::sanitize_html(&stored);
    }
    let bundled = if locale == "id" {
        include_str!("../../resources/views/legal/terms.id.tmpl")
    } else {
        include_str!("../../resources/views/legal/terms.en.tmpl")
    };
    bundled
        .split_once("</h1>")
        .map_or(bundled, |(_, body)| body)
        .trim()
        .to_owned()
}

pub fn normalize_terms(raw: &str) -> Option<String> {
    if raw.len() > CONTENT_LIMIT {
        return None;
    }
    let html = content::sanitize_html(raw);
    (!content::plain_text(&html, content::FORMAT_HTML).trim().is_empty() && html.len() <= CONTENT_LIMIT).then_some(html)
}
