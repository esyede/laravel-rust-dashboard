use laravel::prelude::*;

use crate::http::handlers::api::{me, team_members, teams};
use crate::http::handlers::payment_callbacks;
use crate::http::middleware::{authenticate_token, feature};

/// The public REST API (§6, §4.7, D13); the api feature closes every
/// endpoint before a token is looked at.
pub fn routes(route: &mut Router) {
    route.middleware((feature("api"), authenticate_token)).group(|route| {
        route.get("/v1/me", me::show);
        route.get("/v1/teams/{team}", teams::show);
        route.get("/v1/teams/{team}/members", team_members::index);
    });

    route.post("/webhooks/{gateway}", payment_callbacks::store);

    route.fallback(async || laravel::abort(404));
}
