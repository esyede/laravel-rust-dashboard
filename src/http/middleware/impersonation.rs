use laravel::http::{Next, middleware};
use laravel::prelude::*;

use crate::services::admin_auth::IMPERSONATOR_KEY;

/// Refuses a route while an admin views the app as the member: their own
/// sign-in factors, API tokens and the account itself are theirs to change
/// (I10). An empty `redirect` goes back to the request's own path.
#[middleware]
pub async fn not_impersonating(
    request: Request,
    next: Next,
    redirect: &'static str,
    message: &'static str,
) -> laravel::Result<Response> {
    let session = request.session()?;
    if session.has(IMPERSONATOR_KEY) {
        session.flash("flash.error", message);
        let to = if redirect.is_empty() {
            request.path().to_string()
        } else {
            redirect.to_string()
        };
        return Ok(Redirect::to(to).into_response());
    }
    Ok(next.run(request).await)
}
