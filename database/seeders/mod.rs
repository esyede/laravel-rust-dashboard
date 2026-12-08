//! The demo dataset: 90 days of the app in every scenario (PRD §3, Go
//! `database/seeders`). Teams in every role and billing state, invitations
//! (pending, expired, accepted, declined, revoked), members who were
//! removed, left or lost their team, KYC in every status, devices, API
//! tokens, 2FA, news and banners, notifications and the activity trail.
//!
//! The story is planned first as dated events, then played oldest first, so
//! ids grow with time like in a real database (lists sort by id). Rows are
//! made through the app's services where one exists, so their side effects
//! (notifications, token revocation, anonymisation) are the real ones; their
//! timestamps are then moved back to the event's moment.
//!
//! It runs once: rebuild with `laravel migrate:fresh --seed`.

mod activity;
mod billing;
mod content;
mod people;
mod png;
mod security;
mod teams;

use std::collections::HashMap;
use std::fmt::Display;
use std::future::Future;
use std::pin::Pin;

use laravel::db::{self, col, seeder, values};
use laravel::time::{SignedDuration, Timestamp};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

use crate::models::{Admin, ApiToken, Invoice, KycSubmission, Notification, Plan, Team, User};
use crate::services::{notifications, settings};

pub use security::{DEMO_RECOVERY_CODES, DEMO_TOTP_SECRET};

use content::Article;
use security::DeviceSpec;

#[seeder(default, without_events)]
pub async fn database() -> laravel::Result<()> {
    if User::query().filter(User::email.eq("demo@saas.test")).exists().await? {
        println!("Demo data is already there; rebuild it with: laravel migrate:fresh --seed");
        return Ok(());
    }

    let mut demo = Demo::new();
    demo.plan_admins();
    demo.plan_catalog();
    demo.plan_people();
    demo.plan_teams();
    demo.plan_security();
    demo.plan_kyc();
    demo.plan_api_tokens();
    demo.plan_billing();
    demo.plan_news();
    demo.plan_activity();
    demo.play().await?;
    demo.finish().await?;

    // The dashboard caches settings and charts; drop what the running app holds.
    settings::forget_cache().await;
    laravel::cache::flush().await?;
    Ok(())
}

type Step<'a> = Pin<Box<dyn Future<Output = laravel::Result<()>> + Send + 'a>>;
type Action = Box<dyn for<'a> FnOnce(&'a mut Demo) -> Step<'a> + Send + Sync>;

struct Event {
    at: Timestamp,
    run: Action,
}

/// What the events share: the cast, the clock and the rows made so far.
struct Demo {
    rng: StdRng,
    now: Timestamp,
    events: Vec<Event>,

    // planned up front
    joined: HashMap<&'static str, Timestamp>,
    last_seen: HashMap<&'static str, Timestamp>,
    team_at: HashMap<&'static str, Timestamp>,
    devices: HashMap<&'static str, Vec<DeviceSpec>>,
    articles: Vec<Article>,
    bills: usize,

    // filled while playing
    admins: HashMap<&'static str, Admin>,
    users: HashMap<&'static str, u64>,
    teams: HashMap<&'static str, u64>,
    plans: HashMap<&'static str, Plan>,
    invoices: HashMap<String, Invoice>,
    tokens: HashMap<&'static str, ApiToken>,
    kyc: HashMap<usize, KycSubmission>,
    links: HashMap<(&'static str, &'static str), String>,
}

impl Demo {
    fn new() -> Self {
        Self {
            rng: StdRng::seed_from_u64(20261204),
            now: laravel::now().timestamp(),
            events: Vec::new(),
            joined: HashMap::new(),
            last_seen: HashMap::new(),
            team_at: HashMap::new(),
            devices: HashMap::new(),
            articles: Vec::new(),
            bills: 0,
            admins: HashMap::new(),
            users: HashMap::new(),
            teams: HashMap::new(),
            plans: HashMap::new(),
            invoices: HashMap::new(),
            tokens: HashMap::new(),
            kyc: HashMap::new(),
            links: HashMap::new(),
        }
    }

    /// Schedules `run` for the moment `at` (events at the same moment keep
    /// their planning order).
    fn at<F>(&mut self, at: Timestamp, run: F)
    where
        F: for<'a> FnOnce(&'a mut Demo) -> Step<'a> + Send + Sync + 'static,
    {
        self.events.push(Event { at, run: Box::new(run) });
    }

    /// Runs the events oldest first and stops at the first error.
    async fn play(&mut self) -> laravel::Result<()> {
        let mut events = std::mem::take(&mut self.events);
        events.sort_by_key(|event| event.at);
        for event in events {
            (event.run)(self).await?;
        }
        Ok(())
    }

    /// A random number in `0..n`.
    fn roll(&mut self, n: i64) -> i64 {
        self.rng.gen_range(0..n)
    }

    /// A moment `days` ago at `hour:minute` (UTC), never in the future.
    fn ago(&mut self, days: i64, hour: i64, minute: i64) -> Timestamp {
        let at = midnight(self.now) - day_span(days) + SignedDuration::from_hours(hour) + mins(minute);
        if at < self.now {
            return at;
        }
        let back = 10 + self.roll(50);
        self.now - mins(back)
    }

    /// A moment `days` from now (expiries, period ends).
    fn ahead(&self, days: i64) -> Timestamp {
        self.now + day_span(days)
    }

    fn joined_at(&self, key: &str) -> Timestamp {
        self.joined[key]
    }

    fn user_id(&self, key: &str) -> laravel::Result<u64> {
        self.users.get(key).copied().ok_or_else(|| missing(key))
    }

    async fn user(&self, key: &str) -> laravel::Result<User> {
        User::find(self.user_id(key)?).await?.ok_or_else(|| missing(key))
    }

    async fn team(&self, key: &str) -> laravel::Result<Team> {
        let id = self.teams.get(key).copied().ok_or_else(|| missing(key))?;
        Team::find(id).await?.ok_or_else(|| missing(key))
    }

    fn admin(&self, key: &str) -> laravel::Result<&Admin> {
        self.admins.get(key).ok_or_else(|| missing(key))
    }

    fn plan(&self, code: &str) -> laravel::Result<&Plan> {
        self.plans.get(code).ok_or_else(|| missing(code))
    }

    /// Stores a catalog notification in the user's locale, dated `at`.
    async fn notify(
        &self,
        user: &User,
        kind: &str,
        replace: &[(&str, String)],
        data: serde_json::Value,
        at: Timestamp,
    ) -> laravel::Result<()> {
        let mark = mark().await?;
        notifications::notify(user, kind, replace, Some(data)).await;
        dated(mark, at).await
    }

    /// Profiles were last written at their last sign-in (the services
    /// touched updated_at while wiring teams), and older notifications were
    /// mostly read while the last days' stay unread for the bell.
    async fn finish(&mut self) -> laravel::Result<()> {
        db::query!("UPDATE users SET updated_at = COALESCE(last_login_at, created_at)")
            .update()
            .await?;
        let older = self.now - day_span(4);
        let rows = Notification::query()
            .filter(Notification::read_at.is_null() & Notification::created_at.lt(older))
            .get()
            .await?;
        for row in rows {
            if self.roll(100) >= 85 {
                continue;
            }
            let mut read = row.created_at + mins(20 + self.roll(60 * 30));
            if read > self.now {
                read = self.now - mins(30);
            }
            stamp("notifications", row.id, values! { read_at: read }).await?;
        }
        Ok(())
    }
}

fn mins(n: i64) -> SignedDuration {
    SignedDuration::from_mins(n)
}

fn day_span(n: i64) -> SignedDuration {
    SignedDuration::from_hours(24 * n)
}

/// The start of `at`'s day (UTC).
fn midnight(at: Timestamp) -> Timestamp {
    Timestamp::from_second(at.as_second().div_euclid(86_400) * 86_400).unwrap_or(at)
}

fn missing(what: &str) -> laravel::Error {
    laravel::Error::msg(format!("demo seeder: no {what} yet"))
}

/// A service said no where the story expects a yes.
fn refused(what: impl Display, error: impl Display) -> laravel::Error {
    laravel::Error::msg(format!("demo seeder: {what}: {error}"))
}

/// Rewrites columns of one row (timestamps the services set to now).
async fn stamp(table: &str, id: u64, values: db::Values) -> laravel::Result<()> {
    db::table(table).filter(col("id").eq(id)).update(values).await?;
    Ok(())
}

/// Moves a row's created_at and updated_at to `at`.
async fn created(table: &str, id: u64, at: Timestamp) -> laravel::Result<()> {
    stamp(table, id, values! { created_at: at, updated_at: at }).await
}

/// The newest notification id: what a service stores next is after it.
async fn mark() -> laravel::Result<i64> {
    Ok(db::table("notifications").max::<i64>("id").await?.unwrap_or(0))
}

/// Dates the notifications stored since `mark` at `at`.
async fn dated(mark: i64, at: Timestamp) -> laravel::Result<()> {
    db::table("notifications")
        .filter(col("id").gt(mark))
        .update(values! { created_at: at })
        .await?;
    Ok(())
}
