//! What happened to a team, newest first, for the admin's team page: its
//! audit trail, its invoices raised and paid, what the gateway said about
//! their payments, and what its members were told about it.

use laravel::db::{self, col};
use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{ActivityLog, Invoice, Notification, PaymentEvent, Team, TeamUser, User};
use crate::services::activity::Actors;
use crate::services::plans;
use crate::support::sql::json_text;

/// Events on one page of the timeline.
pub const PAGE: usize = 30;

#[derive(Debug, Serialize)]
pub struct Event {
    pub at: Timestamp,
    /// `activity`, `invoice_created`, `invoice_paid`, `payment` or `notification`.
    pub kind: &'static str,
    /// The source row, to order events of the same moment the same way on
    /// every page.
    #[serde(skip)]
    pub id: u64,
    #[serde(flatten)]
    pub data: Value,
}

/// Where a page starts: events at `at` or older, less the first `skip` of
/// those at exactly `at` (shown already). Rows written in one request often
/// share their moment, so the time alone would lose some at a page break.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cursor {
    pub at: Timestamp,
    pub skip: usize,
}

/// One page of events from `cursor` (the newest when `None`), and where the
/// next page starts when there are older ones.
pub async fn page(team: &Team, cursor: Option<Cursor>) -> laravel::Result<(Vec<Event>, Option<Cursor>)> {
    let before = cursor.map(|cursor| cursor.at);
    // Each source gives enough to fill the page past the events skipped.
    let take = (PAGE + 1 + cursor.map_or(0, |cursor| cursor.skip)) as u64;
    let mut events = Vec::new();
    events.extend(activity(team, before, take).await?);
    events.extend(invoices(team, before, take).await?);
    events.extend(payments(team, before, take).await?);
    events.extend(notifications(team, before, take).await?);
    events.sort_by(|a, b| b.at.cmp(&a.at).then(a.kind.cmp(b.kind)).then(b.id.cmp(&a.id)));
    if let Some(cursor) = cursor {
        let shown = events
            .iter()
            .take_while(|event| event.at == cursor.at)
            .count()
            .min(cursor.skip);
        events.drain(..shown);
    }
    let more = events.len() > PAGE;
    events.truncate(PAGE);
    let next = match (more, events.last()) {
        (true, Some(last)) => {
            let at_last = events.iter().filter(|event| event.at == last.at).count();
            let earlier = cursor
                .filter(|cursor| cursor.at == last.at)
                .map_or(0, |cursor| cursor.skip);
            Some(Cursor {
                at: last.at,
                skip: at_last + earlier,
            })
        }
        _ => None,
    };
    Ok((events, next))
}

async fn activity(team: &Team, before: Option<Timestamp>, take: u64) -> laravel::Result<Vec<Event>> {
    let rows = ActivityLog::query()
        .filter(
            ActivityLog::team_id.eq(team.id)
                | (ActivityLog::subject_type.eq("team") & ActivityLog::subject_id.eq(team.id)),
        )
        .filter(before.map(|at| ActivityLog::created_at.le(at)))
        .order_by(ActivityLog::created_at.desc())
        .order_by(ActivityLog::id.desc())
        .limit(take)
        .get()
        .await?;
    let actors = Actors::of(&rows).await?;
    Ok(rows
        .into_iter()
        .map(|row| Event {
            at: row.created_at,
            kind: "activity",
            id: row.id,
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

async fn invoices(team: &Team, before: Option<Timestamp>, take: u64) -> laravel::Result<Vec<Event>> {
    let raised = Invoice::query()
        .filter(Invoice::team_id.eq(team.id))
        .filter(before.map(|at| Invoice::created_at.le(at)))
        .order_by(Invoice::created_at.desc())
        .order_by(Invoice::id.desc())
        .limit(take)
        .get()
        .await?;
    let paid = Invoice::query()
        .filter(Invoice::team_id.eq(team.id) & Invoice::paid_at.is_not_null())
        .filter(before.map(|at| Invoice::paid_at.le(at)))
        .order_by(Invoice::paid_at.desc())
        .order_by(Invoice::id.desc())
        .limit(take)
        .get()
        .await?;
    let raised = raised.iter().map(|invoice| Event {
        at: invoice.created_at,
        kind: "invoice_created",
        id: invoice.id,
        data: invoice_data(invoice),
    });
    let paid = paid.iter().filter_map(|invoice| {
        Some(Event {
            at: invoice.paid_at?,
            kind: "invoice_paid",
            id: invoice.id,
            data: invoice_data(invoice),
        })
    });
    Ok(raised.chain(paid).collect())
}

/// What the gateway said, less the noise: a payment opened, still unpaid
/// or reported again says nothing the invoice does not.
async fn payments(team: &Team, before: Option<Timestamp>, take: u64) -> laravel::Result<Vec<Event>> {
    let quiet = ["opened", "pending", "repeated", "ignored"];
    let invoice_ids = db::table("invoices").select(["id"]).filter(col("team_id").eq(team.id));
    let rows = PaymentEvent::query()
        .filter(PaymentEvent::invoice_id.is_in(invoice_ids))
        .filter(PaymentEvent::outcome.is_not_in(quiet))
        .filter(before.map(|at| PaymentEvent::created_at.le(at)))
        .order_by(PaymentEvent::created_at.desc())
        .order_by(PaymentEvent::id.desc())
        .limit(take)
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
                id: row.id,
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
async fn notifications(team: &Team, before: Option<Timestamp>, take: u64) -> laravel::Result<Vec<Event>> {
    let mut members: Vec<u64> = TeamUser::query()
        .filter(TeamUser::team_id.eq(team.id))
        .get()
        .await?
        .iter()
        .map(|m| m.user_id)
        .collect();
    members.push(team.owner_id);
    let home = format!("/teams/{}", team.id);
    // Narrowed in SQL (the link as text), then checked exactly.
    let data = || json_text("data");
    let rows: Vec<Notification> = Notification::query()
        .filter(Notification::user_id.is_in(members))
        .filter(db::expr(data()?).contains(format!("{home}/")) | db::expr(data()?).contains(format!("\"{home}\"")))
        .filter(before.map(|at| Notification::created_at.le(at)))
        .order_by(Notification::created_at.desc())
        .order_by(Notification::id.desc())
        .limit(take)
        .get()
        .await?
        .into_iter()
        .filter(|row| {
            row.data
                .as_ref()
                .and_then(|data| data["url"].as_str())
                .is_some_and(|url| url == home || url.starts_with(&format!("{home}/")))
        })
        .collect();
    let users = User::find_many(rows.iter().map(|row| row.user_id).collect::<Vec<_>>()).await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let to = users.iter().find(|user| user.id == row.user_id).map(|user| user.email.clone());
            Event {
                at: row.created_at,
                kind: "notification",
                id: row.id,
                data: json!({ "type": row.kind, "title": row.title, "body": row.body, "user_id": row.user_id, "to": to }),
            }
        })
        .collect())
}
