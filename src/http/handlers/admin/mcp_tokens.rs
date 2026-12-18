//! `/admin/mcp`: the admin's tokens for the read-only MCP endpoint. Each
//! admin sees and revokes only their own.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use laravel::view::View;
use serde_json::json;

use crate::models::{Admin, AdminMcpToken};
use crate::services::{activity, mcp, mcp_tokens};
use crate::support::htmx;

const RAW_TOKEN: &str = "mcp_token";

pub async fn documentation() -> View {
    view(
        "admin.mcp.docs",
        data! { endpoint => laravel::url::to("/api/mcp"), tools => mcp::tools(true) },
    )
}

pub async fn index(Authenticated(admin): Authenticated<Admin>, session: Session) -> laravel::Result<Response> {
    let tokens = AdminMcpToken::query()
        .filter(AdminMcpToken::admin_id.eq(admin.id))
        .order_by(AdminMcpToken::id.desc())
        .get()
        .await?;
    let now = laravel::now().timestamp();
    let rows: Vec<serde_json::Value> = tokens
        .iter()
        .map(|token| json!({ "token": token, "expired": token.expires_at < now }))
        .collect();
    Ok(view(
        "admin.mcp.index",
        data! {
            rows,
            endpoint => laravel::url::to("/api/mcp"),
            raw_token => session.get::<String>(RAW_TOKEN),
        },
    )
    .into_response())
}

#[laravel::input]
#[validate(authenticated)]
pub struct NewToken {
    #[validate(required, max_length(100))]
    name: String,
    sql_access: Option<String>,
}

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<NewToken>,
) -> laravel::Result<Redirect> {
    let (form, request) = input.into_parts();
    let session = request.session()?;
    if form.name.trim().is_empty() {
        let mut errors = laravel::validation::InvalidInput::new();
        errors.add("name", "admin.mcp.name_required");
        return Err(errors.into());
    }
    let sql_access = form.sql_access.as_deref() == Some("true");
    let (raw, token) = mcp_tokens::create(&admin, form.name.trim(), sql_access).await?;
    let entry = activity::Entry::panel("admin.mcp_token_created")
        .with(json!({ "name": token.name, "sql_access": token.sql_access }));
    activity::log_admin(&request, admin.id, entry).await;
    session.flash(RAW_TOKEN, raw);
    session.flash("flash.success", "admin.mcp.created");
    Ok(Redirect::to("/admin/mcp"))
}

pub async fn destroy(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    session: Session,
    request: Request,
) -> laravel::Result<Response> {
    let Some(token) =
        AdminMcpToken::first_where(AdminMcpToken::id.eq(id) & AdminMcpToken::admin_id.eq(admin.id)).await?
    else {
        laravel::abort!(404);
    };
    let name = token.name.clone();
    token.delete().await?;
    let entry = activity::Entry::panel("admin.mcp_token_revoked").with(json!({ "name": name }));
    activity::log_admin(&request, admin.id, entry).await;
    session.flash("flash.success", "admin.mcp.revoked");
    Ok(htmx::location(&request, "/admin/mcp"))
}
