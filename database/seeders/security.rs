use laravel::db::{self, col, values};
use laravel::model::{create, update};
use laravel::time::Timestamp;
use serde_json::json;

use super::content::card_png;
use super::people::{CAST, UA_CHROME_ANDROID, UA_FIREFOX_LINUX, UA_SAFARI_IPHONE};
use super::{Demo, created, dated, day_span, mark, mins, missing, refused, stamp};
use crate::models::{Admin, ApiToken, AuthToken, UserDevice};
use crate::services::auth::{self, PURPOSE_EMAIL_CHANGE, generate_token, hash_token};
use crate::services::{api_tokens, devices, kyc};

/// The authenticator secret of hana@saas.test and ops@saas.test (add it to
/// an authenticator app by hand). 2FA itself is off until an admin switches
/// `security.two_factor_enabled` on.
pub const DEMO_TOTP_SECRET: &str = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";

/// The recovery codes of the two demo accounts with 2FA.
pub const DEMO_RECOVERY_CODES: [&str; 8] = [
    "c0ffee0000000001",
    "c0ffee0000000002",
    "c0ffee0000000003",
    "c0ffee0000000004",
    "c0ffee0000000005",
    "c0ffee0000000006",
    "c0ffee0000000007",
    "c0ffee0000000008",
];

/// A planned sign-in device.
#[derive(Clone)]
pub(super) struct DeviceSpec {
    pub ua: &'static str,
    pub ip: String,
    pub first: Timestamp,
    pub last: Timestamp,
    pub revoked: Option<Timestamp>,
    /// An extra device: the new-device alert went out.
    pub alert: bool,
}

/// One identity check of the story; `reviewed` is days ago, None = pending.
struct Kyc {
    user: &'static str,
    admin: &'static str,
    submitted: i64,
    reviewed: Option<i64>,
    reason: &'static str,
    tint: [u8; 3],
}

const KYC: [Kyc; 11] = [
    kyc("demo", "ops", 72, Some(71), "", [59, 130, 246]),
    kyc(
        "hana",
        "ops",
        62,
        Some(61),
        "Selfie tidak memperlihatkan dokumen yang sama. Mohon foto ulang sambil memegang KTP.",
        [236, 72, 153],
    ),
    kyc("hana", "root", 60, Some(59), "", [236, 72, 153]),
    kyc("tono", "ops", 40, Some(39), "", [16, 185, 129]),
    kyc(
        "yusuf",
        "ops",
        36,
        Some(35),
        "Nama di dokumen tidak sama dengan nama akun.",
        [245, 158, 11],
    ),
    kyc(
        "citra",
        "ops",
        21,
        Some(20),
        "Foto KTP buram, mohon foto ulang di tempat yang terang.",
        [20, 184, 166],
    ),
    kyc("rina", "root", 20, Some(19), "", [139, 92, 246]),
    kyc("nina", "root", 16, Some(15), "", [239, 68, 68]),
    kyc("rudi", "", 5, None, "", [99, 102, 241]),
    kyc("budi", "", 2, None, "", [34, 197, 94]),
    kyc("ivan", "", 1, None, "", [234, 88, 12]),
];

const fn kyc(
    user: &'static str,
    admin: &'static str,
    submitted: i64,
    reviewed: Option<i64>,
    reason: &'static str,
    tint: [u8; 3],
) -> Kyc {
    Kyc {
        user,
        admin,
        submitted,
        reviewed,
        reason,
        tint,
    }
}

impl Demo {
    /// Devices (with new-device alerts, sign-outs, an admin sign-out of a
    /// suspended member), 2FA on and off, email changes and suspensions.
    pub(super) fn plan_security(&mut self) {
        self.plan_devices();

        // Yusuf was suspended; an admin signed him out everywhere.
        let suspended = self.ago(20, 14, 0);
        self.at(suspended, move |d| {
            Box::pin(async move {
                let yusuf = d.user_id("yusuf")?;
                stamp("users", yusuf, values! { suspended_at: suspended }).await?;
                let root = d.as_admin("root")?;
                d.log(
                    root.clone(),
                    "admin.user_suspended",
                    Some(("user", yusuf)),
                    None,
                    None,
                    suspended,
                )
                .await?;
                let count = json!({ "count": d.devices["yusuf"].len() });
                d.log(
                    root,
                    "device.revoked_by_admin",
                    Some(("user", yusuf)),
                    None,
                    Some(count),
                    suspended + mins(1),
                )
                .await
            })
        });
        // Lina was suspended by mistake and let back in.
        for (action, at) in [
            ("admin.user_suspended", self.ago(40, 10, 0)),
            ("admin.user_unsuspended", self.ago(38, 9, 30)),
        ] {
            self.at(at, move |d| {
                Box::pin(async move {
                    let lina = d.user_id("lina")?;
                    d.log(d.as_admin("ops")?, action, Some(("user", lina)), None, None, at)
                        .await
                })
            });
        }

        // Two addresses fixed by an admin, not confirmed by their owners yet (I6).
        for (key, days) in [("cahyo", 63), ("irfan", 20)] {
            let at = self.ago(days, 11, 0);
            self.at(at, move |d| {
                Box::pin(async move {
                    let subject = Some(("user", d.user_id(key)?));
                    let props = json!({ "email_changed": true });
                    d.log(d.as_admin("ops")?, "admin.user_edited", subject, None, Some(props), at)
                        .await
                })
            });
        }

        self.plan_two_factor();
        self.plan_email_changes();
    }

    fn plan_devices(&mut self) {
        for person in CAST {
            let mut specs = vec![DeviceSpec {
                ua: person.ua,
                ip: person.ip.to_string(),
                first: self.joined[person.key],
                last: self.last_seen[person.key],
                revoked: None,
                alert: false,
            }];
            if person.key == "demo" {
                specs.push(DeviceSpec {
                    ua: UA_SAFARI_IPHONE,
                    ip: "203.0.113.11".into(),
                    first: self.ago(60, 19, 30),
                    last: self.ago(41, 21, 0),
                    revoked: Some(self.ago(40, 9, 5)),
                    alert: true,
                });
                specs.push(DeviceSpec {
                    ua: UA_FIREFOX_LINUX,
                    ip: "198.51.100.200".into(),
                    first: self.ago(20, 23, 40),
                    last: self.ago(20, 23, 55),
                    revoked: None,
                    alert: true,
                });
            } else if person.joined > 12 && self.roll(2) == 0 {
                let ip = format!("192.0.2.{}", 150 + self.roll(90));
                let phone = if self.roll(2) == 0 {
                    UA_SAFARI_IPHONE
                } else {
                    UA_CHROME_ANDROID
                };
                if phone != person.ua {
                    let seen = self.last_seen[person.key];
                    let first = self.joined_at(person.key) + day_span(2 + self.roll(person.joined / 2));
                    let last = (first + day_span(self.roll(person.joined / 3 + 1))).min(seen);
                    if first < seen {
                        specs.push(DeviceSpec {
                            ua: phone,
                            ip,
                            first,
                            last,
                            revoked: None,
                            alert: true,
                        });
                    }
                }
            }
            if person.key == "yusuf" {
                let revoked = self.ago(20, 14, 1);
                for spec in &mut specs {
                    spec.revoked = Some(revoked);
                }
            }
            for spec in &specs {
                let (key, spec) = (person.key, spec.clone());
                self.at(spec.first, move |d| Box::pin(d.device(key, spec)));
            }
            self.devices.insert(person.key, specs);
        }
    }

    /// Hana and the ops admin use 2FA; Ivan tried it and turned it off.
    fn plan_two_factor(&mut self) {
        let at = self.ago(80, 9, 0);
        self.at(at, move |d| {
            Box::pin(async move {
                let mut ops = d.admin("ops")?.clone();
                let (codes, updated) = (recovery_hashes(), ops.updated_at);
                update!(ops {
                    totp_secret: Some(DEMO_TOTP_SECRET.to_string()),
                    totp_confirmed_at: Some(at),
                    recovery_codes: Some(db::Json(codes)),
                    updated_at: updated,
                })
                .await?;
                let subject = Some(("admin", ops.id));
                d.admins.insert("ops", ops);
                d.log(d.as_admin("ops")?, "2fa.enabled", subject, None, None, at).await
            })
        });
        let at = self.ago(60, 20, 10);
        self.at(at, move |d| {
            Box::pin(async move {
                let mut hana = d.user("hana").await?;
                update!(hana {
                    totp_secret: Some(DEMO_TOTP_SECRET.to_string()),
                    totp_confirmed_at: Some(at),
                    recovery_codes: Some(db::Json(recovery_hashes())),
                })
                .await?;
                d.log(
                    d.as_user("hana")?,
                    "2fa.enabled",
                    Some(("user", hana.id)),
                    None,
                    None,
                    at,
                )
                .await
            })
        });
        let at = self.ago(40, 21, 0);
        self.at(at, move |d| {
            Box::pin(async move {
                let ivan = d.user_id("ivan")?;
                d.log(d.as_user("ivan")?, "2fa.enabled", Some(("user", ivan)), None, None, at)
                    .await
            })
        });
        let at = self.ago(39, 8, 15);
        self.at(at, move |d| {
            Box::pin(async move {
                let ivan = d.user("ivan").await?;
                d.log(
                    d.as_user("ivan")?,
                    "2fa.disabled",
                    Some(("user", ivan.id)),
                    None,
                    None,
                    at,
                )
                .await?;
                let link = json!({ "url": "/settings/two-factor" });
                d.notify(&ivan, "security.2fa_disabled", &[], link, at).await
            })
        });
    }

    /// Joko's email change went through; Citra's link is waiting in her mailbox.
    fn plan_email_changes(&mut self) {
        let changed = self.ago(30, 13, 0);
        self.at(changed, move |d| {
            Box::pin(async move {
                let joko = d.user("joko").await?;
                create!(AuthToken {
                    user_id: joko.id,
                    email: &joko.email,
                    purpose: PURPOSE_EMAIL_CHANGE,
                    token_hash: generate_token().1,
                    expires_at: changed + mins(30),
                    used_at: changed + mins(4),
                    created_at: changed,
                })
                .await?;
                let subject = Some(("user", joko.id));
                d.log(
                    d.as_user("joko")?,
                    "user.email_change_requested",
                    subject,
                    None,
                    None,
                    changed,
                )
                .await?;
                let link = json!({ "url": "/settings/profile" });
                let text = [("email", joko.email.clone())];
                d.notify(&joko, "security.email_changed", &text, link, changed + mins(4))
                    .await
            })
        });
        let requested = self.now - mins(8);
        self.at(requested, move |d| {
            Box::pin(async move {
                let citra = d.user("citra").await?;
                auth::request_email_change(&citra, "citra.lestari@saas.test").await?;
                db::table("auth_tokens")
                    .filter(col("user_id").eq(citra.id) & col("purpose").eq(PURPOSE_EMAIL_CHANGE))
                    .update(values! { created_at: requested, expires_at: requested + mins(30) })
                    .await?;
                let subject = Some(("user", citra.id));
                d.log(
                    d.as_user("citra")?,
                    "user.email_change_requested",
                    subject,
                    None,
                    None,
                    requested,
                )
                .await
            })
        });
    }

    /// Stores a sign-in device; an extra device of an account raises the
    /// new-device alert (email link + in-app notification, D21).
    async fn device(&mut self, key: &str, spec: DeviceSpec) -> laravel::Result<()> {
        let user = self.user(key).await?;
        let (browser, os) = devices::parse_user_agent(spec.ua);
        let row = create!(UserDevice {
            user_id: user.id,
            fingerprint: format!("{browser}|{os}"),
            browser: browser,
            os: os,
            user_agent: spec.ua,
            ip: &spec.ip,
            revoke_token_hash: spec.alert.then(|| generate_token().1),
            last_seen_at: spec.last,
            revoked_at: spec.revoked,
            created_at: spec.first,
            updated_at: spec.last,
        })
        .await?;
        if spec.alert {
            let text = [("device", devices::name(&row)), ("ip", spec.ip.clone())];
            let link = json!({ "url": "/settings/devices" });
            self.notify(&user, "security.new_device", &text, link, spec.first)
                .await?;
        }
        Ok(())
    }

    /// Every status, a rejection followed by an approved resubmission,
    /// reviews by both admins (D20). Files are stored encrypted like real
    /// uploads, through the KYC service.
    pub(super) fn plan_kyc(&mut self) {
        for (index, row) in KYC.iter().enumerate() {
            let submitted = self.ago(row.submitted, 19, 20);
            self.at(submitted, move |d| Box::pin(d.submit_kyc(index, submitted)));
            let Some(days) = row.reviewed else { continue };
            let reviewed = self.ago(days, 10, 30);
            self.at(reviewed, move |d| Box::pin(d.review_kyc(index, reviewed)));
        }
    }

    async fn submit_kyc(&mut self, index: usize, at: Timestamp) -> laravel::Result<()> {
        let row = &KYC[index];
        let user = self.user(row.user).await?;
        let (document, selfie) = (card_png(row.tint, false), card_png(row.tint, true));
        let submission = kyc::submit(&user, (&document, "image/png"), (&selfie, "image/png"))
            .await?
            .map_err(|error| refused(format!("kyc of {}", row.user), error))?;
        created("kyc_submissions", submission.id, at).await?;
        let subject = Some(("kyc", submission.id));
        self.log(self.as_user(row.user)?, "kyc.submitted", subject, None, None, at)
            .await?;
        self.kyc.insert(index, submission);
        Ok(())
    }

    async fn review_kyc(&mut self, index: usize, at: Timestamp) -> laravel::Result<()> {
        let row = &KYC[index];
        let submission = self.kyc.get(&index).ok_or_else(|| missing("kyc submission"))?;
        let admin: &Admin = self.admin(row.admin)?;
        let mark = mark().await?;
        let reviewed = if row.reason.is_empty() {
            kyc::approve(admin, submission).await?
        } else {
            kyc::reject(admin, submission, row.reason).await?
        };
        reviewed.map_err(|error| refused(format!("review kyc of {}", row.user), error))?;
        dated(mark, at).await?;
        stamp(
            "kyc_submissions",
            submission.id,
            values! { reviewed_at: at, updated_at: at },
        )
        .await
    }

    /// Live, recently used, never used, expiring, expired and revoked tokens
    /// by owners and admins (I15); Eko's goes when he is removed.
    pub(super) fn plan_api_tokens(&mut self) {
        let now = self.now;
        let (created, used) = (self.ago(80, 9, 0), self.ago(41, 23, 0));
        self.token(
            ("acme", "demo"),
            "Old report script",
            created,
            None,
            Some(used),
            Some("old"),
        );
        let (created, used) = (self.ago(70, 14, 5), self.ago(47, 9, 0));
        self.token(("acme", "eko"), "Eko's laptop script", created, None, Some(used), None);
        let created = self.ago(60, 10, 0);
        self.token(("acme", "demo"), "CI deploy", created, None, Some(now - mins(65)), None);
        let (created, expires, used) = (self.ago(50, 14, 0), self.ago(10, 0, 0), self.ago(12, 16, 0));
        self.token(
            ("acme", "demo"),
            "Temporary audit",
            created,
            Some(expires),
            Some(used),
            None,
        );
        let created = self.ago(50, 11, 0);
        self.token(
            ("globex", "hana"),
            "Data warehouse",
            created,
            None,
            Some(now - mins(190)),
            None,
        );
        let at = self.ago(40, 9, 10);
        self.revoke_token(("acme", "demo"), "old", at);
        let (created, used) = (self.ago(30, 15, 0), self.ago(1, 7, 30));
        self.token(
            ("acme", "budi"),
            "Zapier sync",
            created,
            Some(self.ahead(60)),
            Some(used),
            None,
        );
        let (created, used) = (self.ago(30, 10, 0), self.ago(7, 6, 0));
        self.token(("wayne", "umar"), "Reporting", created, None, Some(used), None);
        let (created, used) = (self.ago(25, 12, 0), self.ago(2, 18, 0));
        self.token(("arunika", "hesti"), "Website form", created, None, Some(used), None);
        let created = self.ago(20, 16, 0);
        self.token(
            ("globex", "ivan"),
            "Monitoring",
            created,
            Some(self.ahead(160)),
            Some(now - mins(12)),
            None,
        );
        let created = self.ago(9, 13, 0);
        self.token(
            ("initech", "nina"),
            "Trial integration",
            created,
            Some(self.ahead(21)),
            None,
            None,
        );
    }

    /// Creates an API token through the service, then dates it. An expiry in
    /// the past makes an expired token.
    fn token(
        &mut self,
        (team_key, user_key): (&'static str, &'static str),
        name: &'static str,
        created: Timestamp,
        expires: Option<Timestamp>,
        last_used: Option<Timestamp>,
        keep_as: Option<&'static str>,
    ) {
        self.at(created, move |d| {
            Box::pin(async move {
                let (team, user) = (d.team(team_key).await?, d.user(user_key).await?);
                // The service refuses a past expiry; the real one is stamped after.
                let expiry = expires.map(|_| d.ahead(30));
                let mark = mark().await?;
                let (_, mut token) = api_tokens::create(&user, &team, name, expiry)
                    .await?
                    .map_err(|error| refused(format!("api token {name}"), error))?;
                dated(mark, created).await?;
                token.created_at = created;
                token.last_used_at = last_used;
                token.expires_at = expires.or(token.expires_at);
                let values = values! {
                    created_at: created,
                    last_used_at: last_used,
                    expires_at: token.expires_at,
                };
                stamp("api_tokens", token.id, values).await?;
                let props = json!({ "name": name });
                let subject = Some(("api_token", token.id));
                d.log(
                    d.as_user(user_key)?,
                    "api_token.created",
                    subject,
                    Some(team.id),
                    Some(props),
                    created,
                )
                .await?;
                if let Some(key) = keep_as {
                    d.tokens.insert(key, token);
                }
                Ok(())
            })
        });
    }

    fn revoke_token(&mut self, (team_key, actor_key): (&'static str, &'static str), key: &'static str, at: Timestamp) {
        self.at(at, move |d| {
            Box::pin(async move {
                let team = d.team(team_key).await?;
                let token: ApiToken = d.tokens.get(key).cloned().ok_or_else(|| missing(key))?;
                api_tokens::revoke(&token).await?;
                stamp("api_tokens", token.id, values! { revoked_at: at }).await?;
                let props = json!({ "name": token.name });
                let subject = Some(("api_token", token.id));
                d.log(
                    d.as_user(actor_key)?,
                    "api_token.revoked",
                    subject,
                    Some(team.id),
                    Some(props),
                    at,
                )
                .await
            })
        });
    }
}

fn recovery_hashes() -> Vec<String> {
    DEMO_RECOVERY_CODES.iter().map(|code| hash_token(code)).collect()
}
