use laravel::http::middleware::PreventRequestForgery;
use laravel::http::{Next, middleware};
use laravel::prelude::*;
use laravel::session::StartSession;

/// Pages a visitor reads without a session: a GET that brings no session
/// cookie starts none, so crawlers and link previews leave no session row
/// behind. With the cookie (a member, a chosen locale) the page has its
/// session as usual.
const READABLE_WITHOUT_SESSION: &[&str] = &["/", "/faq", "/terms", "/privacy"];

/// Starts the session on every web route but the readiness probe and the
/// cookieless reads above, so probes and crawlers never mint a session row
/// and a `Set-Cookie` per request.
#[middleware]
pub async fn web_session(request: Request, next: Next) -> laravel::Result<Response> {
    if sessionless(&request) {
        return Ok(next.run(request).await);
    }
    StartSession.handle(request, next).await
}

/// The framework's CSRF check, for requests that have a session. The ones
/// `web_session` lets through without one are reads, which it never blocks.
#[middleware]
pub async fn prevent_request_forgery(request: Request, next: Next) -> laravel::Result<Response> {
    let Some(session) = request.extension::<Session>() else {
        return Ok(next.run(request).await);
    };
    use crate::services::backup::{RESTORE_SESSION_EPOCH, session_epoch};
    let previous = session.get::<String>(RESTORE_SESSION_EPOCH);
    let current = session_epoch().await?;
    if previous != current {
        session.invalidate()?;
        if let Some(epoch) = current {
            session.put(RESTORE_SESSION_EPOCH, epoch);
        }
    }
    PreventRequestForgery::default().handle(request, next).await
}

fn sessionless(request: &Request) -> bool {
    let path = request.path();
    if path == "/ready" || path == "/dev/reload" {
        return true;
    }
    let reading = matches!(request.method().as_str(), "GET" | "HEAD");
    let cookie = &laravel::config().session.cookie;
    READABLE_WITHOUT_SESSION.contains(&path) && reading && request.cookie(cookie).is_none()
}
