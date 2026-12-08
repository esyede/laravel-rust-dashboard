use laravel::http::{Next, middleware};
use laravel::prelude::*;

use crate::http::handlers::two_factor_challenges;
use crate::services::settings::Settings;

/// Never blocked, so admins can still work and turn maintenance off (I13).
const EXEMPT_PREFIXES: &[&str] = &[
    "/admin",
    "/api/",
    "/impersonation/exit",
    "/locale/",
    "/ui/",
    "/build/",
    "/favicon",
    "/.well-known",
];

/// Member pages answer 503 while `app.maintenance` is on (PRD M9, I13).
#[middleware]
pub async fn maintenance_mode(request: Request, next: Next) -> laravel::Result<Response> {
    crate::services::instances::announce();
    let path = request.path();
    let exempt = path == "/up"
        || path == "/ready"
        || EXEMPT_PREFIXES.iter().any(|prefix| path.starts_with(prefix))
        || (path.starts_with("/login/2fa") && admin_second_factor(&request));
    if !exempt && Settings::load().await?.bool("app.maintenance") {
        laravel::abort!(503);
    }
    Ok(next.run(request).await)
}

/// An admin's sign-in passes the shared 2FA page, which must stay open so
/// the panel stays reachable (and maintenance can be switched off).
fn admin_second_factor(request: &Request) -> bool {
    request
        .session()
        .ok()
        .and_then(two_factor_challenges::pending)
        .is_some_and(|(kind, _)| kind == "admin")
}
