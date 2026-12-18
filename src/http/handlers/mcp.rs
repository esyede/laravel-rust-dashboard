//! `/api/mcp`: the panel's data for an admin's AI client, read-only, as a
//! Model Context Protocol server over Streamable HTTP. Each POST carries
//! one JSON-RPC message and gets one JSON answer; no stream, no session.

use laravel::prelude::*;
use serde_json::{Value, json};

use crate::http::middleware::McpCaller;
use crate::services::{activity, mcp};

/// The protocol versions spoken, newest first.
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const MAX_BODY: usize = 64 * 1024;

/// Enough of a tool's arguments for the audit log to hold a whole query.
const MAX_LOGGED: usize = 4500;

fn caller(request: &Request) -> McpCaller {
    request
        .extension::<McpCaller>()
        .cloned()
        .expect("authenticate_mcp runs before the MCP handler")
}

fn answer(id: &Value, result: Value) -> Response {
    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
}

fn error(id: &Value, code: i64, message: &str) -> Response {
    Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })).into_response()
}

pub async fn store(request: Request) -> laravel::Result<Response> {
    let body: &[u8] = request.content().map(|body| body.as_ref()).unwrap_or_default();
    if body.len() > MAX_BODY {
        return Ok(error(&Value::Null, -32600, "request too large"));
    }
    let Ok(message) = serde_json::from_slice::<Value>(body) else {
        return Ok(error(&Value::Null, -32700, "parse error"));
    };
    let (Some(method), true) = (message["method"].as_str(), message.is_object()) else {
        return Ok(error(&Value::Null, -32600, "one JSON-RPC request per POST"));
    };
    // A notification (no id) or a response: nothing to answer.
    let Some(id) = message.get("id").filter(|id| !id.is_null()) else {
        return Ok(StatusCode::ACCEPTED.into_response());
    };
    let params = &message["params"];
    Ok(match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            let version = VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]);
            answer(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "admin-panel", "version": env!("APP_VERSION") },
                    "instructions": "Read-only lookups in the admin panel: members, teams, invoices and their \
                        payments, mail sent, failed jobs, alerts and the audit log. Nothing here changes data.",
                }),
            )
        }
        "ping" => answer(id, json!({})),
        "tools/list" => answer(id, json!({ "tools": mcp::tools(caller(&request).token.sql_access) })),
        "tools/call" => call(&request, id, params).await?,
        _ => error(id, -32601, "method not found"),
    })
}

async fn call(request: &Request, id: &Value, params: &Value) -> laravel::Result<Response> {
    let name = params["name"].as_str().unwrap_or_default();
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let caller = caller(request);
    let Some(result) = mcp::call(name, &args, caller.token.sql_access).await? else {
        return Ok(error(id, -32602, &format!("unknown tool: {name}")));
    };
    // The arguments as given, cut short: a client may send anything.
    let mut arguments = args.to_string();
    if arguments.len() > MAX_LOGGED {
        let cut = (0..=MAX_LOGGED)
            .rev()
            .find(|i| arguments.is_char_boundary(*i))
            .unwrap_or(0);
        arguments.truncate(cut);
    }
    let entry = activity::Entry::panel("admin.mcp_tool_called")
        .with(json!({ "tool": name, "arguments": arguments, "token": caller.token.name }));
    activity::log_admin(request, caller.admin.id, entry).await;
    Ok(answer(
        id,
        match result {
            Ok(data) => json!({
                "content": [{ "type": "text", "text": serde_json::to_string_pretty(&data)? }],
                "structuredContent": data,
            }),
            Err(refusal) => json!({ "content": [{ "type": "text", "text": refusal.to_string() }], "isError": true }),
        },
    ))
}

/// No server-sent stream: clients POST each message.
pub async fn show() -> Response {
    let mut response = StatusCode::METHOD_NOT_ALLOWED.into_response();
    response.headers_mut().insert("Allow", "POST".parse().expect("header"));
    response
}
