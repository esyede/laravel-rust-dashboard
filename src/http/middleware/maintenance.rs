use laravel::http::{Next, middleware};
use laravel::prelude::*;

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
    let exempt = path == "/up" || EXEMPT_PREFIXES.iter().any(|prefix| path.starts_with(prefix));
    if !exempt && Settings::load().await?.bool("app.maintenance") {
        laravel::abort!(503);
    }
    Ok(next.run(request).await)
}
