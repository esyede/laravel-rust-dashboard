use laravel::axum::body::{Body, to_bytes};
use laravel::http::{Next, middleware};
use laravel::prelude::*;
use serde_json::Value;

/// Refuses a request whose path, query or form/JSON values (or keys) are not
/// valid UTF-8 or carry control characters other than tab and line breaks:
/// no form here has a use for them and the database would refuse them
/// (PostgreSQL: NUL and invalid UTF-8), turning a save into an error.
/// Uploaded files are not checked, only text values.
#[middleware]
pub async fn valid_input(mut request: Request, next: Next) -> laravel::Result<Response> {
    let query = request.uri().query().unwrap_or_default().as_bytes().to_vec();
    if !clean_form(&query) || !clean_bytes(&decode(request.path().as_bytes(), false)) {
        laravel::abort!(400);
    }
    let content_type = request.header("content-type").unwrap_or_default().to_ascii_lowercase();
    if content_type.starts_with("application/x-www-form-urlencoded") {
        request.load_input().await?;
        // The parsed form has replaced invalid UTF-8 already, so the raw
        // body is what tells.
        let (parts, body) = request.into_http().into_parts();
        let bytes = to_bytes(body, usize::MAX)
            .await
            .map_err(|error| laravel::Error::new(StatusCode::BAD_REQUEST, error))?;
        if !clean_form(&bytes) {
            laravel::abort!(400);
        }
        request = Request::from_http(laravel::axum::http::Request::from_parts(parts, Body::from(bytes)));
    } else if content_type.starts_with("application/json") || content_type.starts_with("multipart/form-data") {
        // JSON must be valid UTF-8 to parse at all. Multipart text fields
        // arrive with invalid bytes replaced, which no form sends on purpose.
        request.load_input().await?;
        if let Ok(input) = request.parse::<Value>()
            && !clean_value(&input, content_type.starts_with("multipart/"))
        {
            laravel::abort!(400);
        }
    }
    Ok(next.run(request).await)
}

/// Every key and value of `a=1&b=2`, percent-decoded to raw bytes.
fn clean_form(form: &[u8]) -> bool {
    form.split(|&byte| byte == b'&')
        .flat_map(|pair| pair.splitn(2, |&byte| byte == b'='))
        .all(|part| clean_bytes(&decode(part, true)))
}

fn decode(raw: &[u8], plus_is_space: bool) -> Vec<u8> {
    let hex = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        match raw[i] {
            b'%' if i + 2 < raw.len() => match (hex(raw[i + 1]), hex(raw[i + 2])) {
                (Some(high), Some(low)) => {
                    out.push(high << 4 | low);
                    i += 3;
                    continue;
                }
                _ => out.push(b'%'),
            },
            b'+' if plus_is_space => out.push(b' '),
            byte => out.push(byte),
        }
        i += 1;
    }
    out
}

fn clean_bytes(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok_and(clean)
}

fn clean_value(value: &Value, replaced_is_invalid: bool) -> bool {
    let text = |text: &str| clean(text) && !(replaced_is_invalid && text.contains('\u{FFFD}'));
    match value {
        Value::String(value) => text(value),
        Value::Array(items) => items.iter().all(|item| clean_value(item, replaced_is_invalid)),
        Value::Object(fields) => fields
            .iter()
            .all(|(key, item)| text(key) && clean_value(item, replaced_is_invalid)),
        _ => true,
    }
}

/// No control characters but tab, CR and LF.
fn clean(text: &str) -> bool {
    !text
        .chars()
        .any(|c| (c < '\u{20}' && !matches!(c, '\t' | '\n' | '\r')) || c == '\u{7f}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_are_checked_as_raw_bytes() {
        assert!(clean_form(b"name=Ana+Lee&city=M%C3%BCnchen"));
        assert!(clean_form("note=\u{FFFD}".as_bytes()));
        assert!(clean_form(b"a=%EF%BF%BD&b=100%"));
        assert!(!clean_form(b"name=%FF"));
        assert!(!clean_form(b"name=a%00b"));
        assert!(!clean_form(b"%01=x"));
    }
}
