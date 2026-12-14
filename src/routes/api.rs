use laravel::prelude::*;

use crate::http::handlers::api::{me, team_members, teams};
use crate::http::handlers::{mcp, payment_callbacks};
use crate::http::middleware::{
    authenticate_mcp, authenticate_token, feature, throttle_api, throttle_mcp, throttle_webhooks,
};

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

    // Read-only panel data for an admin's AI client.
    route
        .middleware((throttle_mcp, feature("mcp"), authenticate_mcp))
        .group(|route| {
            route.post("/mcp", mcp::store);
            route.get("/mcp", mcp::show);
        });

    // Open during maintenance too: a callback refused then may never be
    // retried, and the customer's payment would go unrecorded.
    route.middleware(throttle_webhooks).group(|route| {
        route.post("/webhooks/{gateway}", payment_callbacks::store);
    });
}
