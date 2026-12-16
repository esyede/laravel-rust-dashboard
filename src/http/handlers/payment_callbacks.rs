//! `POST /api/webhooks/{gateway}`: payment status callbacks. Not behind the
//! billing switch: a payment that arrives after billing was switched off
//! still has to be recorded.

use laravel::prelude::*;
use serde_json::json;

use crate::services::billing::{self, CallbackError};

const MAX_BODY: usize = 1 << 20;

pub async fn store(Params(gateway): Params<String>, request: Request) -> laravel::Result<Response> {
    let answer = |status: u16, body: serde_json::Value| {
        let mut response = Json(body).into_response();
        *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
        response
    };
    let body: &[u8] = request.content().map(|body| body.as_ref()).unwrap_or_default();
    if body.len() > MAX_BODY {
        return Ok(answer(413, json!({ "success": false })));
    }
    let body = body.to_vec();
    let header = |name: &str| request.header(name).map(str::to_string);
    let ip = Some(request.ip().to_string());
    Ok(match billing::handle_callback(&gateway, &body, header, ip).await {
        Ok(Ok(())) => answer(200, json!({ "success": true })),
        Ok(Err(CallbackError::Signature)) => {
            tracing::warn!(%gateway, ip = %request.ip(), "callback: bad signature");
            answer(401, json!({ "success": false, "message": "invalid signature" }))
        }
        Ok(Err(CallbackError::Unknown)) => answer(404, json!({ "success": false, "message": "unknown invoice" })),
        Ok(Err(error)) => {
            tracing::error!(%gateway, ?error, "callback");
            answer(422, json!({ "success": false }))
        }
        Err(error) => {
            tracing::error!(%gateway, %error, "callback");
            answer(500, json!({ "success": false }))
        }
    })
}
