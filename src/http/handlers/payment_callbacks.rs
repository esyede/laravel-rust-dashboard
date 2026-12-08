//! `POST /api/webhooks/{gateway}`: payment status callbacks. Not behind the
//! billing switch: a payment that arrives after billing was switched off
//! still has to be recorded.

use laravel::prelude::*;
use serde_json::json;

use crate::services::billing::{self, CallbackError};

pub async fn store(Params(gateway): Params<String>, request: Request) -> laravel::Result<Response> {
    let answer = |status: u16, body: serde_json::Value| {
        let mut response = Json(body).into_response();
        *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
        response
    };
    let Some(body) = request.content() else {
        return Ok(answer(400, json!({ "success": false })));
    };
    let body = body.to_vec();
    let header = |name: &str| request.header(name).map(str::to_string);
    Ok(match billing::handle_callback(&gateway, &body, header).await? {
        Ok(()) => answer(200, json!({ "success": true })),
        Err(CallbackError::Signature) => {
            tracing::warn!(%gateway, ip = ?request.ip(), "callback: bad signature");
            answer(401, json!({ "success": false, "message": "invalid signature" }))
        }
        Err(CallbackError::Unknown) => answer(404, json!({ "success": false, "message": "unknown invoice" })),
        Err(error) => {
            tracing::error!(%gateway, ?error, "callback");
            answer(422, json!({ "success": false }))
        }
    })
}
