use laravel::db::{self, col, values};
use laravel::model::create;
use laravel::time::Timestamp;
use serde_json::{Value, json};

use super::people::{CAST, IP_ADMIN, UA_ADMIN, cast};
use super::{Demo, day_span, mins, missing, refused, stamp};
use crate::models::{ActivityLog, AdminAuthToken, AuthToken, News, Notification, User};
use crate::services::auth::{PURPOSE_LOGIN, generate_token};
use crate::services::{accounts, content};
use crate::support::lang;

/// admin, moment, action, the member it was about, properties.
type PanelWork = (
    &'static str,
    Timestamp,
    &'static str,
    Option<&'static str>,
    Option<Value>,
);

/// Who an activity row is attributed to, from which browser.
#[derive(Clone)]
pub(super) struct Actor {
    kind: &'static str,
    id: u64,
    ip: String,
    ua: &'static str,
}

impl Demo {
    pub(super) fn as_user(&self, key: &str) -> laravel::Result<Actor> {
        let person = cast(key);
        Ok(Actor {
            kind: "user",
            id: self.user_id(key)?,
            ip: person.ip.into(),
            ua: person.ua,
        })
    }

    pub(super) fn as_admin(&self, key: &str) -> laravel::Result<Actor> {
        let ip = if key == "root" { IP_ADMIN } else { "198.51.100.11" };
        Ok(Actor {
            kind: "admin",
            id: self.admin(key)?.id,
            ip: ip.into(),
            ua: UA_ADMIN,
        })
    }

    /// Appends one activity row dated `at` (the trail is append-only).
    pub(super) async fn log(
        &self,
        who: Actor,
        action: &str,
        subject: Option<(&str, u64)>,
        team_id: Option<u64>,
        properties: Option<Value>,
        at: Timestamp,
    ) -> laravel::Result<()> {
        create!(ActivityLog {
            actor_type: who.kind,
            actor_id: who.id,
            team_id: team_id,
            action: action,
            category: ActivityLog::category_of(action),
            subject_type: subject.map(|(kind, _)| kind.to_string()),
            subject_id: subject.map(|(_, id)| id),
            properties: properties,
            ip: who.ip,
            user_agent: who.ua,
            created_at: at,
        })
        .await?;
        Ok(())
    }

    /// Every published article notified the members who were there when it
    /// went live (news.published, D23); some of them read it later, which
    /// records the reader and counts the view.
    pub(super) fn plan_news(&mut self) {
        let suspended = self.ago(20, 14, 0);
        for index in 0..self.articles.len() {
            let Some(live) = self.articles[index].live.filter(|live| *live <= self.now) else {
                continue;
            };
            let notified = live + mins(1);
            let mut readers = Vec::new();
            for person in CAST {
                if person.pending || self.joined[person.key] > live || (person.key == "yusuf" && live > suspended) {
                    continue;
                }
                readers.push(person.key);
                if person.key == "rina" || self.roll(100) >= 65 {
                    continue;
                }
                let read = (notified + mins(30 + self.roll(60 * 36))).min(self.last_seen[person.key]);
                if read < notified {
                    continue;
                }
                self.at(read, move |d| Box::pin(d.read_article(index, person.key, read)));
            }
            self.at(notified, move |d| Box::pin(d.announce(index, readers, notified)));
        }
    }

    /// Stores news.published for each member, as the news notifier does.
    async fn announce(&mut self, index: usize, keys: Vec<&'static str>, at: Timestamp) -> laravel::Result<()> {
        let article = self.article(index).await?;
        let data = json!({ "url": format!("/news/{}", article.id) });
        let body = content::excerpt_of(&content::plain_text(&article.body, &article.format), 120);
        for key in keys {
            // An account deleted since is not told.
            let Some(&id) = self.users.get(key) else { continue };
            let Some(user) = User::find(id).await? else { continue };
            let title = lang::get_with(
                &user.locale,
                "notification.news.published.title",
                &[("title", article.title.clone())],
            );
            create!(Notification {
                user_id: user.id,
                kind: "news.published",
                title: title,
                body: &body,
                data: data.clone(),
                created_at: at,
            })
            .await?;
        }
        stamp("news", article.id, values! { notified_at: at }).await
    }

    /// Opens the article: one reader row, one more view, the notification read.
    async fn read_article(&mut self, index: usize, key: &str, at: Timestamp) -> laravel::Result<()> {
        let Some(&id) = self.users.get(key) else { return Ok(()) };
        let Some(user) = User::find(id).await? else {
            return Ok(());
        };
        let mut article = self.article(index).await?;
        if !content::record_read(&mut article, &user).await? {
            return Ok(());
        }
        db::table("news_reads")
            .filter(col("news_id").eq(article.id) & col("user_id").eq(user.id))
            .update(values! { created_at: at })
            .await?;
        let url = format!("/news/{}", article.id);
        let notices = Notification::query()
            .filter(Notification::user_id.eq(user.id) & Notification::kind.eq("news.published"))
            .get()
            .await?;
        for notice in notices {
            if notice.data.as_ref().and_then(|data| data["url"].as_str()) == Some(url.as_str()) {
                stamp("notifications", notice.id, values! { read_at: at }).await?;
            }
        }
        Ok(())
    }

    async fn article(&self, index: usize) -> laravel::Result<News> {
        let spec = &self.articles[index];
        let id = spec.id.ok_or_else(|| missing(spec.title))?;
        News::find(id).await?.ok_or_else(|| missing(spec.title))
    }

    /// Sign-ins (with their magic links for the last week), onboarding,
    /// admin work, an impersonation, data exports and an account deleted by
    /// an admin (its trail is anonymised, I17).
    pub(super) fn plan_activity(&mut self) {
        for person in CAST {
            let joined = self.joined_at(person.key);
            self.login(person.key, joined);
            if !person.pending {
                let at = joined + mins(3);
                self.at(at, move |d| {
                    Box::pin(async move {
                        let subject = Some(("user", d.user_id(person.key)?));
                        d.log(
                            d.as_user(person.key)?,
                            "user.onboarding_completed",
                            subject,
                            None,
                            None,
                            at,
                        )
                        .await
                    })
                });
            }
            for day in (person.last + 1..person.joined).rev() {
                if self.roll(100) < 30 {
                    let (hour, minute) = (7 + self.roll(14), self.roll(60));
                    let at = self.ago(day, hour, minute);
                    self.login(person.key, at);
                }
            }
            let last = self.last_seen[person.key];
            if last > joined + mins(60) {
                self.login(person.key, last);
            }
        }

        // Magic links still in flight: Budi's is fresh, Kiki's ran out unused.
        self.magic_link("budi", self.now - mins(6), false);
        let at = self.ago(5, 9, 0);
        self.magic_link("kiki", at, false);

        // Admin sign-ins.
        for (key, every) in [("root", 4), ("ops", 1)] {
            for day in (0..=89).rev().step_by(every) {
                let minute = 30 + self.roll(25);
                let at = self.ago(day, 8, minute);
                self.admin_login(key, at);
            }
        }
        for day in (61..=89).rev().step_by(6) {
            let at = self.ago(day, 9, 0);
            self.admin_login("former", at);
        }

        self.plan_panel_work();

        let at = self.ago(33, 20, 0);
        self.at(at, move |d| {
            Box::pin(async move {
                let budi = d.user_id("budi")?;
                d.log(
                    d.as_user("budi")?,
                    "user.exported",
                    Some(("user", budi)),
                    None,
                    None,
                    at,
                )
                .await
            })
        });
        let at = self.ago(3, 18, 0);
        self.at(at, move |d| {
            Box::pin(async move {
                let demo = d.user_id("demo")?;
                d.log(d.as_user("demo")?, "auth.logout", Some(("user", demo)), None, None, at)
                    .await
            })
        });

        // Rina asked support to delete her account: her trail stays, anonymised.
        let deleted = self.ago(8, 14, 0);
        self.at(deleted, move |d| {
            Box::pin(async move {
                let rina = d.user("rina").await?;
                let id = rina.id;
                accounts::delete(rina)
                    .await?
                    .map_err(|error| refused("delete rina", error))?;
                d.log(
                    d.as_admin("ops")?,
                    "user.deleted",
                    Some(("user", id)),
                    None,
                    None,
                    deleted,
                )
                .await?;
                d.users.remove("rina");
                Ok(())
            })
        });
    }

    fn plan_panel_work(&mut self) {
        let work: [PanelWork; 10] = [
            (
                "root",
                self.ago(89, 9, 0),
                "admin.settings_changed",
                None,
                Some(json!({ "keys": ["app.name", "app.support_email"] })),
            ),
            ("root", self.ago(89, 9, 10), "admin.mail_tested", None, None),
            (
                "root",
                self.ago(70, 11, 0),
                "admin.settings_changed",
                None,
                Some(json!({ "keys": ["limits.team_invites"] })),
            ),
            (
                "root",
                self.ago(50, 16, 0),
                "admin.feature_toggled",
                None,
                Some(json!({ "feature": "impersonation", "enabled": false })),
            ),
            (
                "root",
                self.ago(49, 9, 0),
                "admin.feature_toggled",
                None,
                Some(json!({ "feature": "impersonation", "enabled": true })),
            ),
            (
                "ops",
                self.ago(30, 15, 0),
                "admin.log_file_deleted",
                None,
                Some(json!({ "file": "laravel-2026-09-01.log" })),
            ),
            ("ops", self.ago(25, 13, 0), "user.exported", Some("dimas"), None),
            // Root looked into Citra's account as her, fixed her profile, and left.
            ("root", self.ago(15, 10, 0), "impersonation.start", Some("citra"), None),
            (
                "root",
                self.ago(15, 10, 6),
                "impersonation.write",
                None,
                Some(json!({ "method": "PATCH", "path": "/settings/profile" })),
            ),
            ("root", self.ago(15, 10, 12), "impersonation.stop", Some("citra"), None),
        ];
        for (admin, at, action, member, properties) in work {
            self.at(at, move |d| {
                Box::pin(async move {
                    let subject = match member {
                        Some(key) => Some(("user", d.user_id(key)?)),
                        None => None,
                    };
                    d.log(d.as_admin(admin)?, action, subject, None, properties, at).await
                })
            });
        }
    }

    /// One member sign-in from one of the devices they had then, with the
    /// used magic link for the last week.
    fn login(&mut self, key: &'static str, at: Timestamp) {
        let person = cast(key);
        let (mut ip, mut ua) = (person.ip.to_string(), person.ua);
        let devices = self.devices.get(key).cloned().unwrap_or_default();
        for device in devices {
            if device.first <= at && device.revoked.is_none_or(|revoked| revoked > at) && self.roll(3) == 0 {
                (ip, ua) = (device.ip, device.ua);
            }
        }
        self.at(at, move |d| {
            Box::pin(async move {
                let who = Actor {
                    ip,
                    ua,
                    ..d.as_user(key)?
                };
                d.log(who.clone(), "auth.login", Some(("user", who.id)), None, None, at)
                    .await
            })
        });
        if at > self.now - day_span(7) {
            self.magic_link(key, at - mins(2), true);
        }
    }

    fn magic_link(&mut self, key: &'static str, requested: Timestamp, used: bool) {
        self.at(requested, move |d| {
            Box::pin(async move {
                // The first link is asked before the account exists (auto-register, D2).
                create!(AuthToken {
                    user_id: d.users.get(key).copied(),
                    email: cast(key).email,
                    purpose: PURPOSE_LOGIN,
                    token_hash: generate_token().1,
                    expires_at: requested + mins(30),
                    used_at: used.then_some(requested + mins(2)),
                    created_at: requested,
                })
                .await?;
                Ok(())
            })
        });
    }

    fn admin_login(&mut self, key: &'static str, at: Timestamp) {
        if at > self.now - day_span(7) {
            let requested = at - mins(2);
            self.at(requested, move |d| {
                Box::pin(async move {
                    let admin = d.admin(key)?;
                    create!(AdminAuthToken {
                        admin_id: admin.id,
                        email: &admin.email,
                        token_hash: generate_token().1,
                        expires_at: requested + mins(30),
                        used_at: at,
                        created_at: requested,
                    })
                    .await?;
                    Ok(())
                })
            });
        }
        self.at(at, move |d| {
            Box::pin(async move {
                let subject = Some(("admin", d.admin(key)?.id));
                d.log(d.as_admin(key)?, "admin.login", subject, None, None, at).await
            })
        });
    }
}
