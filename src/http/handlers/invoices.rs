//! `GET /teams/{team}/billing/invoices/{invoice}`: an invoice, its payment
//! method picker or the open payment's instructions.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};

use super::billing::{invoice_row, owned_team};
use crate::models::{Invoice, Team, User};
use crate::services::payment_gateways::{self, Instruction};
use crate::services::{billing, plans};

#[laravel::query]
#[derive(Serialize)]
pub struct Options {
    part: Option<String>,
    change: Option<String>,
}

pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params((team_id, invoice_key)): Params<(u64, String)>,
    Query(options): Query<Options>,
) -> laravel::Result<Response> {
    let team = owned_team(&user, team_id).await?;
    let invoice = find(&team, &invoice_key).await?;
    let row = invoice_row(team.id, &invoice);
    if options.part.as_deref() == Some("status") {
        return Ok(view("billing.invoice_status", data! { invoice => row }).into_response());
    }
    let live = billing::transaction_live(&invoice);
    let choosing = invoice.status == billing::UNPAID && (!live || options.change.as_deref() == Some("1"));
    let (mut channels, mut channels_error) = (Vec::<Value>::new(), false);
    if choosing {
        if payment_gateways::configured().await?.is_empty() {
            channels_error = true;
        } else {
            channels = plans::payable(invoice.amount)
                .await?
                .iter()
                .map(|channel| {
                    json!({ "code": channel.code, "name": channel.name, "group": channel.group_name,
                            "icon": channel.icon, "fee": plans::fee(channel) })
                })
                .collect();
        }
    }
    let mut groups: Vec<String> = Vec::new();
    for channel in &channels {
        let group = channel["group"].as_str().unwrap_or_default().to_string();
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    let instructions: Vec<Instruction> = invoice
        .instructions
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default();
    let instructions: Vec<Value> = instructions
        .into_iter()
        .map(|block| json!({ "title": block.title, "steps": block.steps.iter().map(|step| plain_step(step)).collect::<Vec<_>>() }))
        .collect();
    Ok(view(
        "billing.invoice",
        data! { team, invoice => row, live, choosing, channels, groups, channels_error, instructions },
    )
    .into_response())
}

/// Drops every closed `<...>` tag; a `<` that is never closed stays as text.
fn plain_step(step: &str) -> String {
    let text = step.replace("<br>", " ");
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open..].find('>') else { break };
        out.push_str(&rest[..open]);
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    out.trim().to_string()
}

pub async fn find(team: &Team, key: &str) -> laravel::Result<Invoice> {
    match billing::invoice_of(team, key).await? {
        Some(invoice) => Ok(invoice),
        None => laravel::abort!(404),
    }
}

#[cfg(test)]
mod tests {
    use super::plain_step;

    #[test]
    fn steps_lose_closed_tags_only() {
        assert_eq!(plain_step("Insert <b>card</b><br>then pay"), "Insert card then pay");
        assert_eq!(plain_step("Pay if total < 100"), "Pay if total < 100");
        assert_eq!(plain_step("a <x<y> b"), "a  b");
    }
}
