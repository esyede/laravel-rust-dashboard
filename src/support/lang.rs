//! Translations from `lang/{locale}/{group}.json` (keys `group.a.b`),
//! with `:placeholder` replacement and Laravel plural choices
//! (`{0} none|{1} one|[2,*] :count many`).

use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::Value;

pub const LOCALES: [&str; 2] = ["en", "id"];
pub const FALLBACK: &str = "en";

static CATALOG: OnceLock<HashMap<String, HashMap<String, String>>> = OnceLock::new();

fn catalog() -> &'static HashMap<String, HashMap<String, String>> {
    CATALOG.get_or_init(|| {
        let base = std::env::var("APP_BASE_PATH").unwrap_or_else(|_| env!("CARGO_MANIFEST_DIR").to_string());
        LOCALES
            .iter()
            .map(|locale| (locale.to_string(), load_locale(&format!("{base}/lang/{locale}"))))
            .collect()
    })
}

fn load_locale(dir: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let group = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<Value>(&text) else {
            tracing::warn!(file = %path.display(), "invalid lang file");
            continue;
        };
        flatten(&group, &json, &mut out);
    }
    out
}

fn flatten(prefix: &str, value: &Value, out: &mut HashMap<String, String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                flatten(&format!("{prefix}.{key}"), child, out);
            }
        }
        Value::String(s) => {
            out.insert(prefix.to_string(), s.clone());
        }
        other => {
            out.insert(prefix.to_string(), other.to_string());
        }
    }
}

/// A supported locale, else the fallback.
pub fn normalize(locale: &str) -> &'static str {
    LOCALES.iter().copied().find(|l| *l == locale).unwrap_or(FALLBACK)
}

fn line(locale: &str, key: &str) -> Option<&'static String> {
    let catalog = catalog();
    catalog
        .get(locale)
        .and_then(|m| m.get(key))
        .or_else(|| catalog.get(FALLBACK).and_then(|m| m.get(key)))
}

/// Translates `key`; an unknown key renders as itself.
pub fn get(locale: &str, key: &str) -> String {
    line(locale, key).cloned().unwrap_or_else(|| key.to_string())
}

/// Translates `key` and fills `:name` placeholders (longest names first).
pub fn get_with(locale: &str, key: &str, replace: &[(&str, String)]) -> String {
    fill(get(locale, key), replace)
}

pub fn fill(mut text: String, replace: &[(&str, String)]) -> String {
    let mut pairs: Vec<&(&str, String)> = replace.iter().collect();
    pairs.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    for (name, value) in pairs {
        text = text.replace(&format!(":{name}"), value);
    }
    text
}

/// Picks the plural form of `key` for `n` and fills `:count`.
pub fn choice(locale: &str, key: &str, n: i64, replace: &[(&str, String)]) -> String {
    let text = get(locale, key);
    let picked = pick(&text, n);
    let mut all: Vec<(&str, String)> = replace.to_vec();
    all.push(("count", n.to_string()));
    fill(picked, &all)
}

fn pick(text: &str, n: i64) -> String {
    let parts: Vec<&str> = text.split('|').collect();
    for part in &parts {
        let part = part.trim();
        if let Some(rest) = part.strip_prefix('{')
            && let Some((num, body)) = rest.split_once('}')
        {
            if num.trim().parse::<i64>().ok() == Some(n) {
                return body.trim().to_string();
            }
            continue;
        }
        if let Some(rest) = part.strip_prefix('[')
            && let Some((range, body)) = rest.split_once(']')
        {
            if let Some((from, to)) = range.split_once(',') {
                let low = from.trim().parse::<i64>().unwrap_or(i64::MIN);
                let high = if to.trim() == "*" {
                    i64::MAX
                } else {
                    to.trim().parse::<i64>().unwrap_or(i64::MAX)
                };
                if n >= low && n <= high {
                    return body.trim().to_string();
                }
            }
            continue;
        }
    }
    // Plain "one|many" form.
    match parts.len() {
        0 => String::new(),
        1 => parts[0].trim().to_string(),
        _ => {
            if n == 1 {
                parts[0].trim().to_string()
            } else {
                parts[1].trim().to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_plural_forms() {
        let text = "{0} No readers yet|{1} 1 reader|[2,*] :count readers";
        assert_eq!(pick(text, 0), "No readers yet");
        assert_eq!(pick(text, 1), "1 reader");
        assert_eq!(pick(text, 5), ":count readers");
        assert_eq!(pick("apple|apples", 2), "apples");
    }

    #[test]
    fn fills_longest_placeholder_first() {
        let out = fill(
            ":name and :name_full".into(),
            &[("name", "A".into()), ("name_full", "B".into())],
        );
        assert_eq!(out, "A and B");
    }

    #[test]
    fn both_locales_have_the_same_keys() {
        let catalog = catalog();
        let en: std::collections::BTreeSet<_> = catalog["en"].keys().collect();
        let id: std::collections::BTreeSet<_> = catalog["id"].keys().collect();
        assert!(!en.is_empty());
        assert_eq!(en.difference(&id).collect::<Vec<_>>(), Vec::<&&String>::new());
        assert_eq!(id.difference(&en).collect::<Vec<_>>(), Vec::<&&String>::new());
    }
}
