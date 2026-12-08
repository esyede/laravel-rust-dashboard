use laravel::http::{Next, middleware};
use laravel::prelude::*;

use crate::support::htmx;

/// Turns a redirect answering an htmx request into an htmx navigation
/// (`HX-Location`: ajax swap, URL pushed), so handlers keep their plain
/// "flash + redirect" flow. Otherwise the XHR would follow the redirect and
/// swap the next page into the current target (Go `HtmxRedirect`).
#[middleware]
pub async fn htmx_redirect(request: Request, next: Next) -> Response {
    let is_htmx = htmx::is_htmx(&request);
    let mut response = next.run(request).await;
    if !is_htmx
        || !matches!(
            response.status(),
            StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND | StatusCode::SEE_OTHER | StatusCode::TEMPORARY_REDIRECT
        )
    {
        return response;
    }
    let Some(location) = response.headers_mut().remove("location") else {
        return response;
    };
    *response.status_mut() = StatusCode::OK;
    *response.body_mut() = Default::default();
    response.headers_mut().insert("HX-Location", location);
    response
}
