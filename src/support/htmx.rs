//! htmx helpers (Go `views/page.go`): fragments for htmx requests, toasts
//! through `HX-Trigger`.

use laravel::prelude::*;

pub fn is_htmx(request: &Request) -> bool {
    request.header("hx-request") == Some("true")
}

/// Adds an `HX-Trigger` that app.js shows as a toast.
pub fn toast(mut response: Response, kind: &str, message: &str) -> Response {
    let trigger = serde_json::json!({ "toast": { "type": kind, "message": message } }).to_string();
    if let Ok(value) = trigger.parse() {
        response.headers_mut().insert("HX-Trigger", value);
    }
    response
}
