//! Admin form fields rendered from the settings registry: a feature's
//! modal and the System page's cards.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::services::settings::{CLEAR_SECRET, Errors, Field, Kind, Settings};

/// A setting key as a form field name (`mail.host` → `mail__host`), posted
/// as `settings[mail__host]`.
pub fn form_name(key: &str) -> String {
    key.replace('.', "__")
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Text => "text",
        Kind::Email => "email",
        Kind::Bool => "bool",
        Kind::Int { .. } => "int",
        Kind::Select(_) => "select",
        Kind::Secret => "secret",
        Kind::Lines => "lines",
    }
}

/// The fields for a template. `posted` (after a 422) refills non-secret
/// values; `errors` holds lang keys by setting key.
pub fn inputs(
    settings: &Settings,
    fields: &[Field],
    posted: Option<&[(String, String)]>,
    errors: Option<&Errors>,
) -> Vec<Value> {
    fields
        .iter()
        .filter(|field| !field.hidden)
        .map(|field| {
            let (min, max) = field.min_max();
            let value = match (field.kind, posted) {
                (Kind::Secret, _) => String::new(),
                (_, Some(posted)) => posted
                    .iter()
                    .find(|(key, _)| key == field.key)
                    .map(|(_, value)| value.clone())
                    .unwrap_or_else(|| settings.string(field.key)),
                _ => settings.string(field.key),
            };
            let options: &[&str] = match field.kind {
                Kind::Select(options) => options,
                _ => &[],
            };
            json!({
                "key": field.key,
                "lang": field.key.replace('.', "_"),
                "name": form_name(field.key),
                "kind": kind_name(field.kind),
                "value": value,
                "hint": if field.kind == Kind::Secret { settings.secret_hint(field.key) } else { String::new() },
                "min": min,
                "max": max,
                "options": options,
                "env": settings.from_env(field.key),
                "error": errors.and_then(|errors| errors.get(field.key)),
            })
        })
        .collect()
}

/// The posted values of `fields`. A field left out keeps its stored value;
/// an empty secret keeps the stored one and its clear box removes it; a
/// missing switch is off when `switches_off` (unchecked boxes are not
/// posted).
pub fn read(
    fields: &[Field],
    posted: &HashMap<String, String>,
    clear: &HashMap<String, String>,
    switches_off: bool,
) -> Vec<(String, String)> {
    fields
        .iter()
        .filter(|field| !field.hidden)
        .filter_map(|field| {
            let name = form_name(field.key);
            let value = posted.get(&name);
            let value = match field.kind {
                Kind::Secret if clear.get(&name).is_some_and(|v| v == "1") => CLEAR_SECRET.to_string(),
                Kind::Bool if value.is_some() || switches_off => {
                    (value.map(String::as_str) == Some("true")).to_string()
                }
                _ => value?.clone(),
            };
            Some((field.key.to_string(), value))
        })
        .collect()
}
