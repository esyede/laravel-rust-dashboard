use laravel::prelude::*;

use crate::http::handlers::api::{me, team_members, teams};
use crate::http::handlers::payment_callbacks;
use crate::http::middleware::{authenticate_token, feature, throttle_api};

/// The public REST API; the api feature closes every endpoint before
/// a token is looked at.
pub fn routes(route: &mut Router) {
    route
        .middleware((throttle_api, feature("api"), authenticate_token))
        .group(|route| {
            route.get("/v1/me", me::show);
            route.get("/v1/teams/{team}", teams::show);
            route.get("/v1/teams/{team}/members", team_members::index);
        });

    // Open during maintenance too: a callback refused then may never be
    // retried, and the customer's payment would go unrecorded.
    route.post("/webhooks/{gateway}", payment_callbacks::store);
}
