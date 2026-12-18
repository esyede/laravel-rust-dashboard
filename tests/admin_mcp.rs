use app::models::{ActivityLog, Admin, AdminMcpToken, Invoice, PaymentEvent, Team, User};
use app::services::{mcp_tokens, settings};
use laravel::db::{self, col, values};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};

async fn root() -> laravel::Result<Admin> {
    create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await
}

async fn switch(on: bool) -> laravel::Result<()> {
    settings::update(&[("features.mcp".into(), on.to_string())])
        .await?
        .expect("valid");
    Ok(())
}

fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

#[laravel::test]
async fn the_endpoint_is_closed_until_the_feature_is_on(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let (raw, _) = mcp_tokens::create(&admin, "Claude").await?;
    app.post("/api/mcp")
        .header("Authorization", format!("Bearer {raw}"))
        .json(rpc(1, "ping", json!({})))
        .await
        .assert_status(404);
    app.get("/admin/mcp").acting_as(&admin).await.assert_status(404);
    app.get("/admin/mcp/docs").acting_as(&admin).await.assert_status(404);
    Ok(())
}

#[laravel::test]
async fn admins_mint_and_revoke_their_tokens(app: Application) -> laravel::Result<()> {
    switch(true).await?;
    let admin = root().await?;
    app.post("/admin/mcp")
        .acting_as(&admin)
        .form([("name", "   ")])
        .await
        .assert_invalid(&["name"]);
    app.post("/admin/mcp")
        .acting_as(&admin)
        .form([("name", "Claude on my laptop")])
        .await
        .assert_redirect_to("/admin/mcp");
    app.get("/admin/mcp")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("Claude on my laptop")
        .assert_see("/admin/mcp/docs")
        .assert_dont_see("data-mcp-token ");
    app.get("/admin/mcp/docs")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("Bearer $MCP_TOKEN")
        .assert_see("find_users");
    let token = AdminMcpToken::query().first().await?.expect("minted");
    let days = (token.expires_at.as_second() - laravel::now().timestamp().as_second()) / 86_400;
    assert!((89..=90).contains(&days), "lasts mcp.token_days");
    let (raw, other) = mcp_tokens::create(&admin, "Desktop").await?;
    let bearer = format!("Bearer {raw}");
    app.post("/api/mcp")
        .header("Authorization", &bearer)
        .json(rpc(1, "ping", json!({})))
        .await
        .assert_ok();
    let stranger = create!(Admin {
        name: "Other",
        email: "other@example.com",
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await?;
    app.delete(format!("/admin/mcp/{}", other.id))
        .acting_as(&stranger)
        .await
        .assert_status(404);
    app.delete(format!("/admin/mcp/{}", other.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.success", "admin.mcp.revoked");
    app.post("/api/mcp")
        .header("Authorization", &bearer)
        .json(rpc(2, "ping", json!({})))
        .await
        .assert_status(401);
    app.assert_database_has("activity_logs", json!({ "action": "admin.mcp_token_created" }))
        .await;
    app.assert_database_has("activity_logs", json!({ "action": "admin.mcp_token_revoked" }))
        .await;
    Ok(())
}

#[laravel::test]
async fn an_ai_client_reads_the_panel_and_changes_nothing(app: Application) -> laravel::Result<()> {
    switch(true).await?;
    let admin = root().await?;
    let (raw, _) = mcp_tokens::create(&admin, "Claude").await?;
    let bearer = format!("Bearer {raw}");
    let user = create!(User {
        name: "Taylor",
        email: "taylor@example.com",
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await?;
    let team = create!(Team {
        name: "Acme",
        owner_id: user.id
    })
    .await?;
    let invoice = create!(Invoice {
        number: "INV-202612-0001",
        team_id: Some(team.id),
        plan_id: 1,
        plan_name: "Pro",
        period: "monthly",
        kind: "new",
        status: "unpaid",
        amount: 50_000
    })
    .await?;
    create!(PaymentEvent {
        gateway: "tripay",
        source: "callback",
        invoice_id: invoice.id,
        outcome: "signature",
        ip: "203.0.113.7",
        payload: r#"{"secret":"raw body"}"#,
        created_at: laravel::now()
    })
    .await?;

    app.post("/api/mcp")
        .json(rpc(1, "ping", json!({})))
        .await
        .assert_status(401)
        .assert_header("WWW-Authenticate", "Bearer");
    app.post("/api/mcp")
        .header("Authorization", &bearer)
        .header("Origin", "https://evil.example")
        .json(rpc(1, "ping", json!({})))
        .await
        .assert_status(403);

    app.post("/api/mcp")
        .header("Authorization", &bearer)
        .json(rpc(
            1,
            "initialize",
            json!({ "protocolVersion": "2025-03-26", "capabilities": {} }),
        ))
        .await
        .assert_ok()
        .assert_json_path("result.protocolVersion", "2025-03-26")
        .assert_json_path("result.capabilities.tools.listChanged", false);
    app.post("/api/mcp")
        .header("Authorization", &bearer)
        .json(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .await
        .assert_status(202);
    let tools = app
        .post("/api/mcp")
        .header("Authorization", &bearer)
        .json(rpc(2, "tools/list", json!({})))
        .await
        .json();
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(
        names,
        [
            "find_users",
            "team",
            "invoice",
            "mail_history",
            "failed_jobs",
            "recent_alerts",
            "activity_log"
        ]
    );

    let call =
        |id: u64, name: &str, arguments: Value| rpc(id, "tools/call", json!({ "name": name, "arguments": arguments }));
    app.post("/api/mcp")
        .header("Authorization", &bearer)
        .json(call(3, "find_users", json!({ "query": "taylor" })))
        .await
        .assert_json_path("result.structuredContent.users.0.email", "taylor@example.com")
        .assert_json_path("result.structuredContent.users.0.status", "active");
    let found = app
        .post("/api/mcp")
        .header("Authorization", &bearer)
        .json(call(4, "invoice", json!({ "number": "INV-202612-0001" })))
        .await
        .json();
    let content = &found["result"]["structuredContent"];
    assert_eq!(content["invoice"]["status"], "unpaid");
    assert_eq!(content["payment_events"][0]["outcome"], "signature");
    assert_eq!(content["payment_events"][0]["ip"], "203.0.113.x");
    assert!(!found.to_string().contains("raw body"), "no raw gateway body");
    app.post("/api/mcp")
        .header("Authorization", &bearer)
        .json(call(5, "team", json!({ "team_id": team.id })))
        .await
        .assert_json_path("result.structuredContent.team.owner", "taylor@example.com")
        .assert_json_path("result.structuredContent.invoices.0.number", "INV-202612-0001");

    create!(ActivityLog {
        actor_type: "user",
        actor_id: user.id,
        team_id: team.id,
        action: "device.revoked_by_email",
        category: "device",
        properties: Some(json!({ "ip": "198.51.100.9" }))
    })
    .await?;
    let audit = app
        .post("/api/mcp")
        .header("Authorization", &bearer)
        .json(call(51, "activity_log", json!({ "team_id": team.id })))
        .await
        .json();
    assert_eq!(
        audit["result"]["structuredContent"]["entries"][0]["properties"]["ip"],
        "198.51.100.x"
    );
    app.post("/api/mcp")
        .header("Authorization", &bearer)
        .json(call(6, "find_users", json!({ "query": "t" })))
        .await
        .assert_json_path("result.isError", true);
    app.post("/api/mcp")
        .header("Authorization", &bearer)
        .json(call(7, "delete_user", json!({})))
        .await
        .assert_json_path("error.code", -32602);
    app.post("/api/mcp")
        .header("Authorization", &bearer)
        .json(rpc(8, "resources/list", json!({})))
        .await
        .assert_json_path("error.code", -32601);
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "admin.mcp_tool_called", "actor_id": admin.id }),
    )
    .await;

    // Expired, or the admin suspended: the token no longer works.
    db::table("admins")
        .filter(col("id").eq(admin.id))
        .update(values! { suspended_at: laravel::now() })
        .await?;
    app.post("/api/mcp")
        .header("Authorization", &bearer)
        .json(rpc(9, "ping", json!({})))
        .await
        .assert_status(401);
    db::table("admins")
        .filter(col("id").eq(admin.id))
        .update(values! { suspended_at: None::<laravel::time::Timestamp> })
        .await?;
    app.travel(91.days());
    app.post("/api/mcp")
        .header("Authorization", &bearer)
        .json(rpc(10, "ping", json!({})))
        .await
        .assert_status(401);
    Ok(())
}
