//! The read-only tools an AI client calls over MCP (`/api/mcp`): what an
//! operator looks up when a member writes in. Every tool only reads, caps
//! its rows, and leaves out secrets: tokens, sign-in links, payment codes,
//! raw gateway bodies; IP addresses are masked.

use serde_json::{Value, json};

use crate::models::{
    ActivityLog, AdminAlert, FailedJob, Invoice, MailLog, PaymentEvent, Plan, Subscription, Team, TeamUser, User,
};
use crate::services::{failed_jobs, mcp_sql};

/// A tool's input could not be used; the client sees the message.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Refusal(pub String);

fn refuse(message: impl Into<String>) -> laravel::Result<Result<Value, Refusal>> {
    Ok(Err(Refusal(message.into())))
}

/// The tools, as `tools/list` describes them; the SQL ones only for a
/// token allowed to run SQL.
pub fn tools(sql: bool) -> Value {
    let int = |description: &str| json!({ "type": "integer", "description": description });
    let text = |description: &str| json!({ "type": "string", "description": description });
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({
            "name": name,
            "description": description,
            "inputSchema": { "type": "object", "properties": properties, "required": required },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        })
    };
    let mut tools = json!([
        tool(
            "find_users",
            "Members whose email or name contains the query (up to 10): status, verification, last sign-in, teams.",
            json!({ "query": text("Part of an email address or a name, at least 2 characters.") }),
            &["query"],
        ),
        tool(
            "team",
            "A team: owner, members (up to 50), subscription and its 10 latest invoices.",
            json!({ "team_id": int("The team's id.") }),
            &["team_id"],
        ),
        tool(
            "invoice",
            "An invoice by number (or id) with every gateway event about its payment.",
            json!({ "number": text("The invoice number, such as INV-202612-0001, or its id.") }),
            &["number"],
        ),
        tool(
            "mail_history",
            "The mail sent to an address, newest first, and what became of each.",
            json!({ "email": text("The recipient's address."), "limit": int("At most 50; 20 by default.") }),
            &["email"],
        ),
        tool(
            "failed_jobs",
            "Background jobs that failed for good, newest first, and how many jobs wait on the queue.",
            json!({ "limit": int("At most 20; 10 by default.") }),
            &[],
        ),
        tool(
            "recent_alerts",
            "The alerts sent to the admins lately (failing jobs, a stuck queue, refused payments).",
            json!({ "hours": int("How far back, at most 168; 24 by default.") }),
            &[],
        ),
        tool(
            "activity_log",
            "Audit entries, newest first, by member, team or action.",
            json!({
                "user_id": int("Entries by this member."),
                "team_id": int("Entries about this team."),
                "action": text("Actions starting with this, such as auth. or billing."),
                "limit": int("At most 50; 20 by default."),
            }),
            &[],
        ),
    ]);
    if sql && let Some(list) = tools.as_array_mut() {
        list.push(tool(
            "describe_tables",
            "Every table the SQL tool can read, with its columns and types; columns marked hidden or masked come \
             back that way.",
            json!({}),
            &[],
        ));
        list.push(tool(
            "sql_query",
            "Runs one read-only SELECT (CTEs, joins and aggregates allowed) and returns its rows. Secret columns \
             (token hashes, 2FA secrets, payloads, payment codes) and the sessions and cache tables cannot be \
             named; in results, secrets read [hidden] and names, email addresses, phone numbers and IP addresses \
             are masked (plans and channels: use their code); a name, phone, email or IP column must keep such \
             an alias (lower(name) AS name). Only common functions; no comments or variables. \
             Runs within 5 seconds.",
            json!({
                "sql": text("The SELECT statement, written for the panel's database."),
                "limit": int("At most 500 rows; 100 by default."),
            }),
            &["sql"],
        ));
    }
    tools
}

/// Runs a tool; `None` when there is no tool by that name, or it is a
/// SQL tool and `sql` is off.
pub async fn call(name: &str, args: &Value, sql: bool) -> laravel::Result<Option<Result<Value, Refusal>>> {
    let result = match name {
        "describe_tables" if sql => mcp_sql::describe().await?,
        "sql_query" if sql => mcp_sql::query(args).await?,
        "find_users" => find_users(args).await?,
        "team" => team(args).await?,
        "invoice" => invoice(args).await?,
        "mail_history" => mail_history(args).await?,
        "failed_jobs" => failed(args).await?,
        "recent_alerts" => recent_alerts(args).await?,
        "activity_log" => activity_log(args).await?,
        _ => return Ok(None),
    };
    Ok(Some(result))
}

pub(crate) fn limit(args: &Value, default: u64, max: u64) -> u64 {
    args["limit"].as_u64().unwrap_or(default).clamp(1, max)
}

/// Keeps the network, drops the host: enough to tell places apart.
pub fn mask_ip(ip: &str) -> String {
    if let Some((network, _)) = ip.rsplit_once('.') {
        return format!("{network}.x");
    }
    let groups: Vec<&str> = ip.split(':').take(3).collect();
    if groups.len() < 3 {
        return String::new();
    }
    format!("{}:…", groups.join(":"))
}

async fn find_users(args: &Value) -> laravel::Result<Result<Value, Refusal>> {
    let query = args["query"].as_str().unwrap_or_default().trim();
    if query.chars().count() < 2 {
        return refuse("query needs at least 2 characters");
    }
    let users = User::query()
        .filter(User::email.contains(query) | User::name.contains(query))
        .order_by(User::id)
        .limit(10)
        .get()
        .await?;
    let ids: Vec<u64> = users.iter().map(|user| user.id).collect();
    let memberships = TeamUser::query().filter(TeamUser::user_id.is_in(ids)).get().await?;
    let teams = Team::query()
        .filter(Team::id.is_in(memberships.iter().map(|m| m.team_id).collect::<Vec<_>>()))
        .get()
        .await?;
    let found: Vec<Value> = users
        .iter()
        .map(|user| {
            let teams: Vec<Value> = memberships
                .iter()
                .filter(|m| m.user_id == user.id)
                .filter_map(|m| {
                    let team = teams.iter().find(|team| team.id == m.team_id)?;
                    Some(json!({ "id": team.id, "name": team.name, "role": m.role }))
                })
                .collect();
            json!({
                "id": user.id, "name": user.name, "email": user.email,
                "status": if user.suspended_at.is_some() { "suspended" } else { "active" },
                "email_verified_at": user.email_verified_at, "last_login_at": user.last_login_at,
                "two_factor": user.totp_confirmed_at.is_some(), "teams": teams,
            })
        })
        .collect();
    Ok(Ok(json!({ "users": found })))
}

fn invoice_row(invoice: &Invoice) -> Value {
    json!({
        "id": invoice.id, "number": invoice.number, "team_id": invoice.team_id, "plan": invoice.plan_name,
        "period": invoice.period, "kind": invoice.kind, "status": invoice.status, "amount": invoice.amount,
        "fee": invoice.fee_customer, "total": invoice.total_amount, "due_at": invoice.due_at,
        "paid_at": invoice.paid_at, "gateway": invoice.gateway, "gateway_status": invoice.gateway_status,
        "payment_method": invoice.payment_method, "created_at": invoice.created_at,
    })
}

async fn team(args: &Value) -> laravel::Result<Result<Value, Refusal>> {
    let Some(id) = args["team_id"].as_u64() else {
        return refuse("team_id must be a number");
    };
    let Some(team) = Team::find(id).await? else {
        return refuse(format!("no team {id}"));
    };
    let memberships = TeamUser::query()
        .filter(TeamUser::team_id.eq(team.id))
        .order_by(TeamUser::id)
        .limit(50)
        .get()
        .await?;
    let users = User::query()
        .filter(User::id.is_in(memberships.iter().map(|m| m.user_id).collect::<Vec<_>>()))
        .get()
        .await?;
    let members: Vec<Value> = memberships
        .iter()
        .filter_map(|m| {
            let user = users.iter().find(|user| user.id == m.user_id)?;
            Some(json!({ "user_id": user.id, "email": user.email, "role": m.role, "joined_at": m.created_at }))
        })
        .collect();
    let subscription = match Subscription::first_where(Subscription::team_id.eq(team.id)).await? {
        Some(sub) => {
            let plan = Plan::find(sub.plan_id).await?.map(|plan| plan.name);
            json!({
                "plan": plan, "period": sub.period, "starts_at": sub.starts_at, "ends_at": sub.ends_at,
                "cancel_at_period_end": sub.cancel_at_period_end, "canceled_at": sub.canceled_at,
            })
        }
        None => Value::Null,
    };
    let invoices: Vec<Value> = Invoice::query()
        .filter(Invoice::team_id.eq(team.id))
        .order_by(Invoice::id.desc())
        .limit(10)
        .get()
        .await?
        .iter()
        .map(invoice_row)
        .collect();
    let owner = User::find(team.owner_id).await?.map(|user| user.email);
    Ok(Ok(json!({
        "team": { "id": team.id, "name": team.name, "owner": owner, "created_at": team.created_at },
        "members": members, "subscription": subscription, "invoices": invoices,
    })))
}

async fn invoice(args: &Value) -> laravel::Result<Result<Value, Refusal>> {
    let number = args["number"].as_str().map(str::trim).unwrap_or_default();
    let by_number = Invoice::first_where(Invoice::number.eq(number)).await?;
    let found = match (by_number, number.parse::<u64>()) {
        (Some(invoice), _) => Some(invoice),
        (None, Ok(id)) => Invoice::find(id).await?,
        (None, Err(_)) => None,
    };
    let Some(invoice) = found else {
        return refuse(format!("no invoice {number}"));
    };
    let events: Vec<Value> = PaymentEvent::query()
        .filter(PaymentEvent::invoice_id.eq(invoice.id))
        .order_by(PaymentEvent::id)
        .limit(50)
        .get()
        .await?
        .iter()
        .map(|event| {
            json!({
                "at": event.created_at, "source": event.source, "gateway": event.gateway,
                "status": event.status, "outcome": event.outcome, "total_amount": event.total_amount,
                "message": event.message, "ip": event.ip.as_deref().map(mask_ip),
            })
        })
        .collect();
    Ok(Ok(
        json!({ "invoice": invoice_row(&invoice), "payment_events": events }),
    ))
}

async fn mail_history(args: &Value) -> laravel::Result<Result<Value, Refusal>> {
    let email = args["email"].as_str().unwrap_or_default().trim().to_lowercase();
    if !email.contains('@') {
        return refuse("email must be an address");
    }
    let mails: Vec<Value> = MailLog::query()
        .filter(MailLog::recipient.eq(&email))
        .order_by(MailLog::id.desc())
        .limit(limit(args, 20, 50))
        .get()
        .await?
        .iter()
        .map(|mail| {
            json!({
                "template": mail.template, "subject": mail.subject, "status": mail.status,
                "attempts": mail.attempts, "error": mail.error, "queued_at": mail.created_at, "sent_at": mail.sent_at,
            })
        })
        .collect();
    let suppressed = crate::services::mail_suppressions::suppressed(&email).await?;
    Ok(Ok(json!({ "email": email, "suppressed": suppressed, "mails": mails })))
}

async fn failed(args: &Value) -> laravel::Result<Result<Value, Refusal>> {
    let jobs: Vec<Value> = FailedJob::query()
        .order_by(FailedJob::id.desc())
        .limit(limit(args, 10, 20))
        .get()
        .await?
        .iter()
        .map(|job| {
            let error: String = job.error.lines().next().unwrap_or_default().chars().take(300).collect();
            json!({
                "id": job.id, "job": failed_jobs::name(&job.payload), "queue": format!("{}:{}", job.connection, job.queue),
                "error": error, "failed_at": job.failed_at,
            })
        })
        .collect();
    let total = FailedJob::query().count().await?;
    let depth = failed_jobs::depth().await.ok().flatten().map(|sizes| {
        json!({ "waiting": sizes.pending, "delayed": sizes.delayed, "running": sizes.reserved,
                "oldest_waiting": sizes.oldest_pending, "approximate": sizes.approximate })
    });
    Ok(Ok(json!({ "failed_total": total, "failed": jobs, "queue": depth })))
}

async fn recent_alerts(args: &Value) -> laravel::Result<Result<Value, Refusal>> {
    let hours = args["hours"].as_i64().unwrap_or(24).clamp(1, 168);
    let since = laravel::now().timestamp() - laravel::time::SignedDuration::from_hours(hours);
    let alerts: Vec<Value> = AdminAlert::query()
        .filter(AdminAlert::created_at.gt(since))
        .order_by(AdminAlert::id.desc())
        .limit(100)
        .get()
        .await?
        .iter()
        .map(|alert| json!({ "kind": alert.kind, "count": alert.count, "at": alert.created_at }))
        .collect();
    Ok(Ok(json!({ "hours": hours, "alerts": alerts })))
}

/// Audit properties with any IP address in them masked.
fn masked(properties: Option<Value>) -> Option<Value> {
    let mut properties = properties?;
    if let Some(map) = properties.as_object_mut() {
        for (key, value) in map.iter_mut() {
            if (key == "ip" || key.ends_with("_ip"))
                && let Some(ip) = value.as_str()
            {
                *value = Value::String(mask_ip(ip));
            }
        }
    }
    Some(properties)
}

async fn activity_log(args: &Value) -> laravel::Result<Result<Value, Refusal>> {
    let by_user = args["user_id"]
        .as_u64()
        .map(|id| ActivityLog::actor_type.eq("user") & ActivityLog::actor_id.eq(id));
    let by_team = args["team_id"].as_u64().map(|id| ActivityLog::team_id.eq(id));
    let by_action = args["action"]
        .as_str()
        .map(str::trim)
        .filter(|action| !action.is_empty())
        .map(|action| ActivityLog::action.starts_with(action));
    let entries: Vec<Value> = ActivityLog::query()
        .filter(by_user)
        .filter(by_team)
        .filter(by_action)
        .order_by(ActivityLog::id.desc())
        .limit(limit(args, 20, 50))
        .get()
        .await?
        .iter()
        .map(|entry| {
            json!({
                "at": entry.created_at, "action": entry.action, "actor": entry.actor_type, "actor_id": entry.actor_id,
                "team_id": entry.team_id, "subject": entry.subject_type, "subject_id": entry.subject_id,
                "properties": masked(entry.properties.clone()), "ip": mask_ip(&entry.ip),
            })
        })
        .collect();
    Ok(Ok(json!({ "entries": entries })))
}
