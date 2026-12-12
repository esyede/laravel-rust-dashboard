//! What happened to a team, newest first, for the admin's team page: its
//! audit trail, its invoices raised and paid, what the gateway said about
//! their payments, and what its members were told about it.

use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{ActivityLog, Invoice, Notification, PaymentEvent, Team, TeamUser};
use crate::services::activity::Actors;
use crate::services::plans;

/// Events on one page of the timeline.
pub const PAGE: usize = 30;

/// Notifications looked at per page: a member's may be about other teams.
const NOTIFICATIONS_SCANNED: u64 = 200;

#[derive(Debug, Serialize)]
pub struct Event {
    pub at: Timestamp,
    /// `activity`, `invoice_created`, `invoice_paid`, `payment` or `notification`.
    pub kind: &'static str,
    #[serde(flatten)]
    pub data: Value,
}

/// One page of events before `before` (all when `None`), and the cursor of
/// the next page when there are older ones.
pub async fn page(team: &Team, before: Option<Timestamp>) -> laravel::Result<(Vec<Event>, Option<Timestamp>)> {
    let mut events = Vec::new();
    events.extend(activity(team, before).await?);
    events.extend(invoices(team, before).await?);
    events.extend(payments(team, before).await?);
    events.extend(notifications(team, before).await?);
    events.sort_by_key(|event| std::cmp::Reverse(event.at));
    let more = events.len() > PAGE;
    events.truncate(PAGE);
    let next = more.then(|| events.last().map(|event| event.at)).flatten();
    Ok((events, next))
}

async fn activity(team: &Team, before: Option<Timestamp>) -> laravel::Result<Vec<Event>> {
    let rows = ActivityLog::query()
        .filter(
            ActivityLog::team_id.eq(team.id)
                | (ActivityLog::subject_type.eq("team") & ActivityLog::subject_id.eq(team.id)),
        )
        .filter(before.map(|at| ActivityLog::created_at.lt(at)))
        .order_by(ActivityLog::created_at.desc())
        .limit(PAGE as u64 + 1)
        .get()
        .await?;
    let actors = Actors::of(&rows).await?;
    Ok(rows
        .into_iter()
        .map(|row| Event {
            at: row.created_at,
            kind: "activity",
            data: json!({
                "action": row.action, "actor_type": row.actor_type, "actor_id": row.actor_id,
                "actor_name": actors.name(&row), "properties": row.properties,
            }),
        })
        .collect())
}

fn invoice_data(invoice: &Invoice) -> Value {
    json!({
        "invoice_id": invoice.id, "number": invoice.number, "plan": invoice.plan_name, "period": invoice.period,
        "invoice_kind": invoice.kind, "status": invoice.status, "amount": plans::idr(invoice.amount),
    })
}

async fn invoices(team: &Team, before: Option<Timestamp>) -> laravel::Result<Vec<Event>> {
    let raised = Invoice::query()
        .filter(Invoice::team_id.eq(team.id))
        .filter(before.map(|at| Invoice::created_at.lt(at)))
        .order_by(Invoice::created_at.desc())
        .limit(PAGE as u64 + 1)
        .get()
        .await?;
    let paid = Invoice::query()
        .filter(Invoice::team_id.eq(team.id) & Invoice::paid_at.is_not_null())
        .filter(before.map(|at| Invoice::paid_at.lt(at)))
        .order_by(Invoice::paid_at.desc())
        .limit(PAGE as u64 + 1)
        .get()
        .await?;
    let raised = raised.iter().map(|invoice| Event {
        at: invoice.created_at,
        kind: "invoice_created",
        data: invoice_data(invoice),
    });
    let paid = paid.iter().filter_map(|invoice| {
        Some(Event {
            at: invoice.paid_at?,
            kind: "invoice_paid",
            data: invoice_data(invoice),
        })
    });
    Ok(raised.chain(paid).collect())
}

/// What the gateway said, less the noise: a payment opened, still unpaid
/// or reported again says nothing the invoice does not.
async fn payments(team: &Team, before: Option<Timestamp>) -> laravel::Result<Vec<Event>> {
    let quiet = ["opened", "pending", "repeated", "ignored"];
    let invoice_ids = laravel::db::table("invoices")
        .select(["id"])
        .filter(laravel::db::col("team_id").eq(team.id));
    let rows = PaymentEvent::query()
        .filter(PaymentEvent::invoice_id.is_in(invoice_ids))
        .filter(PaymentEvent::outcome.is_not_in(quiet))
        .filter(before.map(|at| PaymentEvent::created_at.lt(at)))
        .order_by(PaymentEvent::created_at.desc())
        .limit(PAGE as u64 + 1)
        .get()
        .await?;
    let ids: Vec<u64> = rows.iter().filter_map(|row| row.invoice_id).collect();
    let numbers = Invoice::find_many(ids).await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let number = numbers
                .iter()
                .find(|invoice| Some(invoice.id) == row.invoice_id)
                .map(|invoice| invoice.number.clone());
            Event {
                at: row.created_at,
                kind: "payment",
                data: json!({
                    "invoice_id": row.invoice_id, "number": number, "outcome": row.outcome,
                    "source": row.source, "gateway": row.gateway, "message": row.message,
                }),
            }
        })
        .collect())
}

/// What its members were told about this team: notifications whose link
/// leads into it.
async fn notifications(team: &Team, before: Option<Timestamp>) -> laravel::Result<Vec<Event>> {
    let mut members: Vec<u64> = TeamUser::query()
        .filter(TeamUser::team_id.eq(team.id))
        .get()
        .await?
        .iter()
        .map(|m| m.user_id)
        .collect();
    members.push(team.owner_id);
    let home = format!("/teams/{}", team.id);
    let about_team = |row: &Notification| {
        row.data
            .as_ref()
            .and_then(|data| data["url"].as_str())
            .is_some_and(|url| url == home || url.starts_with(&format!("{home}/")))
    };
    let rows: Vec<Notification> = Notification::query()
        .filter(Notification::user_id.is_in(members))
        .filter(before.map(|at| Notification::created_at.lt(at)))
        .order_by(Notification::created_at.desc())
        .limit(NOTIFICATIONS_SCANNED)
        .get()
        .await?
        .into_iter()
        .filter(about_team)
        .take(PAGE + 1)
        .collect();
    let users = crate::models::User::find_many(rows.iter().map(|row| row.user_id).collect::<Vec<_>>()).await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let to = users.iter().find(|user| user.id == row.user_id).map(|user| user.email.clone());
            Event {
                at: row.created_at,
                kind: "notification",
                data: json!({ "type": row.kind, "title": row.title, "body": row.body, "user_id": row.user_id, "to": to }),
            }
        })
        .collect())
}
