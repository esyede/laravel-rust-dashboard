use laravel::http::{Next, middleware};
use laravel::prelude::*;
use serde_json::Value;

/// Refuses a request whose path, query or form/JSON values (or keys) carry
/// control characters other than tab and line breaks, or are not valid
/// UTF-8: no form here has a use for them and the database would refuse
/// them (PostgreSQL: NUL), turning a save into an error. Uploads are not
/// read (Go `ValidInput`).
#[middleware]
pub async fn valid_input(mut request: Request, next: Next) -> laravel::Result<Response> {
    let raw = format!("{}?{}", request.path(), request.uri().query().unwrap_or_default());
    let decoded = url::form_urlencoded::parse(raw.as_bytes())
        .all(|(key, value)| clean(&key) && clean(&value) && !key.contains('\u{FFFD}') && !value.contains('\u{FFFD}'));
    if !decoded || !clean(&percent_decoded(request.path())) {
        laravel::abort!(400);
    }
    let content_type = request.header("content-type").unwrap_or_default().to_ascii_lowercase();
    if content_type.starts_with("application/x-www-form-urlencoded") || content_type.starts_with("application/json") {
        request.load_input().await?;
        if let Ok(input) = request.parse::<Value>()
            && !clean_value(&input)
        {
            laravel::abort!(400);
        }
    }
    Ok(next.run(request).await)
}

fn percent_decoded(path: &str) -> String {
    url::form_urlencoded::parse(format!("p={}", path.replace('+', "%2B")).as_bytes())
        .map(|(_, value)| value.into_owned())
        .next()
        .unwrap_or_default()
}

fn clean_value(value: &Value) -> bool {
    match value {
        Value::String(text) => clean(text),
        Value::Array(items) => items.iter().all(clean_value),
        Value::Object(fields) => fields.iter().all(|(key, item)| clean(key) && clean_value(item)),
        _ => true,
    }
}

/// No control characters but tab, CR and LF.
fn clean(text: &str) -> bool {
    !text
        .chars()
        .any(|c| (c < '\u{20}' && !matches!(c, '\t' | '\n' | '\r')) || c == '\u{7f}')
}
