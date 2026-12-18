use laravel::db::values;
use laravel::model::create;
use laravel::time::Timestamp;
use rand::Rng;
use serde_json::json;

use super::{Demo, day_span, mins, missing, stamp};
use crate::models::{Invoice, Plan, Subscription, Team, User};
use crate::services::billing::{CANCELED, EXPIRED, NEW, PAID, RENEWAL, UNPAID, invoice_path};
use crate::services::payment_gateways::{self, Instruction};
use crate::services::plans::{self, MONTHLY, TRIAL, YEARLY};
use crate::support::timezones;

/// What an invoice is for.
#[derive(Clone, Copy)]
struct Bill {
    team: &'static str,
    plan: &'static str,
    period: &'static str,
    kind: &'static str,
}

const fn bill(team: &'static str, plan: &'static str, period: &'static str, kind: &'static str) -> Bill {
    Bill {
        team,
        plan,
        period,
        kind,
    }
}

/// How a subscription stands today, besides its plan and period.
#[derive(Default)]
struct Terms {
    reminder_stage: i32,
    cancel_at_period_end: bool,
    /// The plan and period it moves to at renewal.
    next: Option<(&'static str, &'static str)>,
    canceled_at: Option<Timestamp>,
    ended_notified_at: Option<Timestamp>,
}

impl Demo {
    /// Gives the teams every subscription state the module knows: active
    /// monthly with an open renewal, yearly with a scheduled downgrade,
    /// trialing, in grace, ended, renewal stopped, granted by an admin and
    /// ended by an admin — with the invoices (paid, unpaid with a live or a
    /// lapsed payment, expired, canceled) and owner notifications that go
    /// with them. The billing feature stays off until an admin switches it
    /// on.
    pub(super) fn plan_billing(&mut self) {
        self.plan_acme_billing();
        self.plan_globex_billing();
        self.plan_initech_billing();
        self.plan_umbrella_billing();
        self.plan_stark_billing();

        // Wayne Enterprises: Pro monthly, renewal switched off by the owner.
        let (issued, paid, until) = (self.ago(15, 9, 50), self.ago(15, 10, 0), self.ahead(15));
        self.paid(bill("wayne", "pro", MONTHLY, NEW), issued, paid, "SHOPEEPAY", until);
        let terms = Terms {
            cancel_at_period_end: true,
            ..Terms::default()
        };
        self.subscribe("wayne", "pro", MONTHLY, (paid, until), terms);

        // Arunika Studio: an admin granted Business for 30 days (support case).
        let (starts, ends) = (self.ago(10, 15, 0), self.ahead(20));
        self.subscribe("arunika", "business", MONTHLY, (starts, ends), Terms::default());

        // Bumi Hijau Farm: trial ended early by an admin.
        let (starts, ends, ended) = (self.ago(21, 10, 0), self.ago(7, 10, 0), self.ago(15, 16, 0));
        let terms = Terms {
            canceled_at: Some(ended),
            ended_notified_at: Some(ended),
            ..Terms::default()
        };
        self.subscribe("bumi", "pro", TRIAL, (starts, ends), terms);
    }

    /// Pro monthly since day 85; this period's renewal is open and a BRIVA
    /// virtual account is waiting for payment.
    fn plan_acme_billing(&mut self) {
        let pro = |kind| bill("acme", "pro", MONTHLY, kind);
        let (started, ends) = (self.ago(85, 9, 20), self.ahead(5));
        let terms = Terms {
            reminder_stage: 7,
            ..Terms::default()
        };
        self.subscribe("acme", "pro", MONTHLY, (started, ends), terms);
        let (issued, until) = (self.ago(85, 9, 15), self.ago(55, 9, 20));
        self.paid(pro(NEW), issued, started, "BRIVA", until);
        let (issued, paid, until) = (self.ago(62, 0, 5), self.ago(56, 20, 0), self.ago(25, 9, 20));
        self.paid(pro(RENEWAL), issued, paid, "QRIS", until);
        let (issued, paid) = (self.ago(32, 0, 5), self.ago(27, 11, 40));
        self.paid(pro(RENEWAL), issued, paid, "MANDIRIVA", ends);
        let (issued, due) = (self.ago(2, 0, 5), self.ahead(8));
        self.issue(pro(RENEWAL), issued, due, None, "acme.open");
        let at = self.ago(2, 0, 6);
        self.reminder("acme", "pro", 7, ends, Some("acme.open"), at);
        let (opened, expires) = (self.ago(1, 20, 10), self.ahead(1));
        self.attempt("acme.open", "BRIVA", opened, expires, true);
    }

    /// Business yearly, moving down to Pro monthly at renewal. Hana first
    /// picked monthly, then cancelled that invoice.
    fn plan_globex_billing(&mut self) {
        let (issued, due) = (self.ago(71, 16, 0), self.ago(64, 16, 0));
        self.issue(
            bill("globex", "business", MONTHLY, NEW),
            issued,
            due,
            Some("hana"),
            "globex.first",
        );
        let at = self.ago(70, 9, 50);
        self.settle("globex.first", CANCELED, at);
        let (issued, paid, until) = (self.ago(70, 9, 55), self.ago(70, 10, 0), self.ahead(295));
        self.paid(bill("globex", "business", YEARLY, NEW), issued, paid, "BCAVA", until);
        let terms = Terms {
            next: Some(("pro", MONTHLY)),
            ..Terms::default()
        };
        self.subscribe("globex", "business", YEARLY, (paid, until), terms);
    }

    /// Pro trial ending in 3 days (one trial per owner).
    fn plan_initech_billing(&mut self) {
        let (starts, ends) = (self.ago(11, 9, 0), self.ahead(3));
        let terms = Terms {
            reminder_stage: 3,
            ..Terms::default()
        };
        self.subscribe("initech", "pro", TRIAL, (starts, ends), terms);
        for (days, ago) in [(7, 4), (3, 0)] {
            let at = self.ago(ago, 0, 5);
            self.at(at, move |d| {
                Box::pin(async move {
                    let (team, nina) = (d.team("initech").await?, d.user("nina").await?);
                    let text = billing_text(&team, d.plan("pro")?, days, ends, &nina);
                    d.notify(&nina, "billing.trial_ending", &text, billing_link(&team), at)
                        .await
                })
            });
        }
    }

    /// Pro monthly ended yesterday; the renewal is unpaid (a QRIS payment
    /// lapsed), so the team is in its grace days.
    fn plan_umbrella_billing(&mut self) {
        let pro = |kind| bill("umbrella", "pro", MONTHLY, kind);
        let (issued, started, until) = (self.ago(61, 13, 50), self.ago(61, 14, 0), self.ago(31, 14, 0));
        self.paid(pro(NEW), issued, started, "OVO", until);
        let ended = self.ago(1, 14, 0);
        let terms = Terms {
            reminder_stage: 1,
            ..Terms::default()
        };
        self.subscribe("umbrella", "pro", MONTHLY, (started, ended), terms);
        let (issued, paid) = (self.ago(38, 0, 5), self.ago(31, 9, 0));
        self.paid(pro(RENEWAL), issued, paid, "DANA", ended);
        let (issued, due) = (self.ago(8, 0, 5), self.ahead(2));
        self.issue(pro(RENEWAL), issued, due, None, "umbrella.late");
        for days in [7, 3, 1] {
            let at = self.ago(1 + days, 14, 5);
            self.reminder("umbrella", "pro", days, ended, Some("umbrella.late"), at);
        }
        let (opened, expires) = (self.ago(3, 21, 0), self.ago(3, 22, 0));
        self.attempt("umbrella.late", "QRIS", opened, expires, false);
    }

    /// On the legacy Starter plan, which is no longer sold — no renewal
    /// could be issued, so it ended after grace. Sinta then opened a
    /// Business invoice she let expire, and a Pro invoice she cancelled.
    fn plan_stark_billing(&mut self) {
        let (issued, started, ends) = (self.ago(54, 9, 50), self.ago(54, 10, 0), self.ago(24, 10, 0));
        self.paid(
            bill("stark", "starter", MONTHLY, NEW),
            issued,
            started,
            "ALFAMART",
            ends,
        );
        let ended = self.ago(21, 10, 5);
        let terms = Terms {
            reminder_stage: 1,
            ended_notified_at: Some(ended),
            ..Terms::default()
        };
        self.subscribe("stark", "starter", MONTHLY, (started, ends), terms);
        for days in [7, 3, 1] {
            let at = self.ago(24 + days, 10, 5);
            self.reminder("stark", "starter", days, ends, None, at);
        }
        self.at(ended, move |d| {
            Box::pin(async move {
                let (team, sinta) = (d.team("stark").await?, d.user("sinta").await?);
                let text = [("plan", d.plan("starter")?.name.clone()), ("team", team.name.clone())];
                d.notify(&sinta, "billing.ended", &text, billing_link(&team), ended)
                    .await
            })
        });

        let (issued, due) = (self.ago(20, 11, 0), self.ago(13, 11, 0));
        self.issue(
            bill("stark", "business", MONTHLY, NEW),
            issued,
            due,
            Some("sinta"),
            "stark.expired",
        );
        let (opened, expires) = (self.ago(20, 11, 5), self.ago(17, 11, 5));
        self.attempt("stark.expired", "INDOMARET", opened, expires, false);
        let at = self.ago(13, 11, 5);
        self.settle("stark.expired", EXPIRED, at);
        let (issued, due) = (self.ago(12, 15, 0), self.ago(5, 15, 0));
        self.issue(
            bill("stark", "pro", MONTHLY, NEW),
            issued,
            due,
            Some("sinta"),
            "stark.canceled",
        );
        let at = self.ago(12, 15, 30);
        self.settle("stark.canceled", CANCELED, at);
    }

    /// Stores the team's subscription as it stands today, created when it
    /// started. A trial also marks its owner's one trial used.
    fn subscribe(
        &mut self,
        team_key: &'static str,
        plan_code: &'static str,
        period: &'static str,
        (starts, ends): (Timestamp, Timestamp),
        terms: Terms,
    ) {
        self.at(starts, move |d| {
            Box::pin(async move {
                let team = d.team(team_key).await?;
                let next_plan_id = match terms.next {
                    Some((code, _)) => Some(d.plan(code)?.id),
                    None => None,
                };
                let trial_used_at = (period == TRIAL).then_some(starts);
                create!(Subscription {
                    team_id: team.id,
                    plan_id: d.plan(plan_code)?.id,
                    period: period,
                    starts_at: starts,
                    ends_at: ends,
                    cancel_at_period_end: terms.cancel_at_period_end,
                    next_plan_id: next_plan_id,
                    next_period: terms.next.map(|(_, period)| period.to_string()),
                    canceled_at: terms.canceled_at,
                    trial_used_at: trial_used_at,
                    reminder_stage: terms.reminder_stage,
                    ended_notified_at: terms.ended_notified_at,
                    created_at: starts,
                    updated_at: starts,
                })
                .await?;
                if trial_used_at.is_some() {
                    stamp("users", team.owner_id, values! { trial_used_at: starts }).await?;
                }
                Ok(())
            })
        });
    }

    /// Creates an unpaid invoice with the price of the plan copied in, kept
    /// as `name`; `by` is the owner who opened it (None = the billing run).
    fn issue(&mut self, bill: Bill, issued: Timestamp, due: Timestamp, by: Option<&'static str>, name: &str) {
        let random: [u8; 3] = self.rng.r#gen();
        let name = name.to_string();
        self.at(issued, move |d| {
            Box::pin(async move {
                let team = d.team(bill.team).await?;
                let plan = d.plan(bill.plan)?.clone();
                let created_by = match by {
                    Some(key) => Some(d.user_id(key)?),
                    None => None,
                };
                let number = format!("INV{}{}", issued.strftime("%Y%m%d"), hex::encode(random).to_uppercase());
                let invoice = create!(Invoice {
                    number: number,
                    team_id: Some(team.id),
                    team_name: &team.name,
                    plan_id: plan.id,
                    plan_name: &plan.name,
                    period: bill.period,
                    kind: bill.kind,
                    status: UNPAID,
                    amount: plans::price(&plan, bill.period),
                    due_at: due,
                    created_by: created_by,
                    created_at: issued,
                    updated_at: issued,
                })
                .await?;
                d.invoices.insert(name, invoice);
                Ok(())
            })
        });
    }

    /// Closes an invoice without payment (canceled or expired).
    fn settle(&mut self, name: &'static str, status: &'static str, at: Timestamp) {
        self.at(at, move |d| {
            Box::pin(async move {
                let invoice = d.invoices.get(name).ok_or_else(|| missing(name))?;
                stamp("invoices", invoice.id, values! { status: status, updated_at: at }).await
            })
        });
    }

    /// Issues an invoice that was paid through `channel` at `paid_at`, and
    /// tells the owner (billing.paid) until when the team is covered.
    fn paid(&mut self, bill: Bill, issued: Timestamp, paid_at: Timestamp, channel: &'static str, until: Timestamp) {
        self.bills += 1;
        let name = format!("paid.{}", self.bills);
        let by = (bill.kind == NEW).then(|| owner_key(bill.team));
        self.issue(bill, issued, issued + day_span(7), by, &name);
        let mut opened = paid_at - mins(4);
        if opened <= issued {
            opened = issued + mins(1);
        }
        self.attempt(&name, channel, opened, paid_at + day_span(1), false);
        self.at(paid_at, move |d| {
            Box::pin(async move {
                let team = d.team(bill.team).await?;
                let invoice = d.invoices.get(&name).ok_or_else(|| missing(&name))?.clone();
                let values = values! {
                    status: PAID,
                    paid_at: paid_at,
                    gateway_status: payment_gateways::PAID,
                    updated_at: paid_at,
                };
                stamp("invoices", invoice.id, values).await?;
                if let Some(owner) = User::find(team.owner_id).await? {
                    let text = [
                        ("plan", d.plan(bill.plan)?.name.clone()),
                        ("team", team.name.clone()),
                        ("date", date_for(&owner, until)),
                    ];
                    let link = json!({ "url": invoice_path(team.id, &invoice) });
                    d.notify(&owner, "billing.paid", &text, link, paid_at).await?;
                }
                Ok(())
            })
        });
    }

    /// Records a TriPay payment for the invoice: live (still payable) or lapsed.
    fn attempt(&mut self, name: &str, code: &'static str, opened: Timestamp, expires: Timestamp, live: bool) {
        let salt = self.roll(9999) as u64;
        let name = name.to_string();
        self.at(opened, move |d| {
            Box::pin(async move {
                let invoice = d.invoices.get(&name).ok_or_else(|| missing(&name))?;
                let channel = plans::find_channel_by_code(code).await?.ok_or_else(|| missing(code))?;
                let mut fee = channel.fee_flat;
                if let Ok(percent) = channel.fee_percent.parse::<f64>()
                    && percent > 0.0
                {
                    fee += (invoice.amount as f64 * percent / 100.0 + 0.5) as u64;
                }
                let status = if live {
                    payment_gateways::PENDING
                } else {
                    payment_gateways::EXPIRED
                };
                let reference = format!(
                    "T{}{:010}",
                    4000 + invoice.team_id.unwrap_or_default(),
                    invoice.id * 7919 + salt
                );
                let (steps, qr_url, pay_code) = match channel.group_name.as_str() {
                    "QRIS" => (
                        vec![
                            "Open any banking or e-wallet app that supports QRIS.".to_string(),
                            "Scan the QR code on this page.".into(),
                            "Check the amount and confirm.".into(),
                        ],
                        Some(format!("https://tripay.co.id/qr/{reference}")),
                        None,
                    ),
                    "E-Wallet" => (
                        vec![
                            format!("You are taken to the {} app.", channel.name),
                            "Check the amount and confirm with your PIN.".into(),
                        ],
                        None,
                        None,
                    ),
                    group => {
                        let steps = if group == "Convenience Store" {
                            vec![
                                format!("Go to the nearest {} cashier.", channel.name),
                                "Say you want to pay a TriPay bill and show the pay code.".into(),
                                "Keep the receipt.".into(),
                            ]
                        } else {
                            vec![
                                "Open your banking app.".to_string(),
                                "Choose payment → virtual account.".into(),
                                "Enter the pay code shown on this page.".into(),
                                "Check the amount and confirm.".into(),
                            ]
                        };
                        (steps, None, Some(format!("8{:011}", invoice.id * 104_729 + salt)))
                    }
                };
                let instructions = serde_json::to_string(&[Instruction {
                    title: channel.name.clone(),
                    steps,
                }])?;
                let values = values! {
                    attempts: 1,
                    gateway: "tripay",
                    gateway_reference: &reference,
                    gateway_merchant_ref: format!("{}-1", invoice.number),
                    gateway_status: status,
                    payment_method: &channel.code,
                    payment_name: &channel.name,
                    fee_customer: fee,
                    total_amount: invoice.amount + fee,
                    transaction_expires_at: expires,
                    checkout_url: format!("https://tripay.co.id/checkout/{reference}"),
                    qr_url: qr_url,
                    pay_code: pay_code,
                    instructions: instructions,
                    updated_at: opened,
                };
                stamp("invoices", invoice.id, values).await
            })
        });
    }

    /// The 7/3/1-day renewal reminder the billing run sends the owner.
    fn reminder(
        &mut self,
        team_key: &'static str,
        plan_code: &'static str,
        days: i64,
        ends: Timestamp,
        invoice: Option<&'static str>,
        at: Timestamp,
    ) {
        self.at(at, move |d| {
            Box::pin(async move {
                let team = d.team(team_key).await?;
                let link = match invoice.and_then(|name| d.invoices.get(name)) {
                    Some(invoice) => json!({ "url": invoice_path(team.id, invoice) }),
                    None => billing_link(&team),
                };
                if let Some(owner) = User::find(team.owner_id).await? {
                    let text = billing_text(&team, d.plan(plan_code)?, days, ends, &owner);
                    d.notify(&owner, "billing.reminder", &text, link, at).await?;
                }
                Ok(())
            })
        });
    }
}

/// The cast member who founds a paying team.
fn owner_key(team_key: &str) -> &'static str {
    match team_key {
        "acme" => "demo",
        "globex" => "hana",
        "initech" => "nina",
        "umbrella" => "rudi",
        "stark" => "sinta",
        _ => "tono",
    }
}

fn billing_text(team: &Team, plan: &Plan, days: i64, ends: Timestamp, owner: &User) -> [(&'static str, String); 4] {
    [
        ("plan", plan.name.clone()),
        ("team", team.name.clone()),
        ("days", days.to_string()),
        ("date", date_for(owner, ends)),
    ]
}

fn billing_link(team: &Team) -> serde_json::Value {
    json!({ "url": format!("/teams/{}/billing", team.id) })
}

/// A date as the billing run writes it: dd-mm-yyyy in the owner's zone.
fn date_for(user: &User, at: Timestamp) -> String {
    let zone = timezones::display_zone(&user.timezone, "UTC");
    at.in_tz(&zone)
        .map(|at| at.strftime("%d-%m-%Y").to_string())
        .unwrap_or_default()
}
