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

/// Sends the browser to `path`: htmx follows it without a full reload
/// (`HX-Location`), a plain request gets a redirect (Go `views.Redirect`).
pub fn location(request: &Request, path: &str) -> Response {
    if !is_htmx(request) {
        return Redirect::to(path).into_response();
    }
    let mut response = ().into_response();
    if let Ok(value) = path.parse() {
        response.headers_mut().insert("HX-Location", value);
    }
    response
}
