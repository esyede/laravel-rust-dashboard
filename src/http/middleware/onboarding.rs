use laravel::auth::Auth;
use laravel::http::{Next, middleware};
use laravel::prelude::*;

use crate::models::User;
use crate::services::auth;

/// Holds every member page until the one-time onboarding (name and terms
/// consent) is done (D2, I17, M13-1). Run after Authenticate.
#[middleware]
pub async fn needs_onboarding(auth: Auth<User>, request: Request, next: Next) -> laravel::Result<Response> {
    let allowed = matches!(request.uri().path(), "/onboarding" | "/logout");
    match auth.user().await? {
        Some(user) if !allowed && auth::needs_onboarding(&user) => Ok(Redirect::to("/onboarding").into_response()),
        _ => Ok(next.run(request).await),
    }
}
