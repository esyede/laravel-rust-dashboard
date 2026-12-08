use std::collections::BTreeMap;

use laravel::model::create;
use laravel::time::{SignedDuration, Timestamp};

use super::{Demo, created, midnight, missing, png};
use crate::models::{Admin, Plan};
use crate::services::content::{self, BannerInput, FORMAT_HTML, FORMAT_TEXT, NewsInput};
use crate::services::entitlements::LIMIT_TEAM_INVITES;
use crate::services::plans::{self, ChannelInput, Entitlements, PlanInput};

/// A news article of the story; its id is known once it is written.
pub(super) struct Article {
    pub title: &'static str,
    /// None = draft; after now = scheduled.
    pub live: Option<Timestamp>,
    pub id: Option<u64>,
}

struct Channel {
    code: &'static str,
    name: &'static str,
    group: &'static str,
    description: &'static str,
    flat: u64,
    percent: &'static str,
    min: u64,
    max: u64,
    expiry: (i64, i64),
    active: bool,
}

#[allow(clippy::too_many_arguments)]
const fn channel(
    code: &'static str,
    name: &'static str,
    group: &'static str,
    description: &'static str,
    flat: u64,
    percent: &'static str,
    (min, max): (u64, u64),
    expiry: (i64, i64),
) -> Channel {
    Channel {
        code,
        name,
        group,
        description,
        flat,
        percent,
        min,
        max,
        expiry,
        active: true,
    }
}

const VA: &str = "Virtual Account";
const STORE: &str = "Convenience Store";
const WALLET: &str = "E-Wallet";

const CHANNELS: [Channel; 12] = [
    channel(
        "BRIVA",
        "BRI Virtual Account",
        VA,
        "",
        4250,
        "0",
        (10_000, 10_000_000),
        (60, 4320),
    ),
    channel(
        "BNIVA",
        "BNI Virtual Account",
        VA,
        "",
        4250,
        "0",
        (10_000, 10_000_000),
        (60, 4320),
    ),
    channel(
        "MANDIRIVA",
        "Mandiri Virtual Account",
        VA,
        "",
        4250,
        "0",
        (10_000, 10_000_000),
        (60, 4320),
    ),
    channel(
        "BCAVA",
        "BCA Virtual Account",
        VA,
        "Paid within 15 minutes or the code expires.",
        5500,
        "0",
        (10_000, 10_000_000),
        (15, 4320),
    ),
    channel(
        "PERMATAVA",
        "Permata Virtual Account",
        VA,
        "",
        4250,
        "0",
        (10_000, 10_000_000),
        (60, 4320),
    ),
    Channel {
        active: false,
        ..channel(
            "CIMBVA",
            "CIMB Niaga Virtual Account",
            VA,
            "Under maintenance by the bank.",
            4250,
            "0",
            (10_000, 10_000_000),
            (60, 4320),
        )
    },
    channel(
        "QRIS",
        "QRIS",
        "QRIS",
        "Scan with any banking or e-wallet app.",
        750,
        "0.70",
        (1000, 5_000_000),
        (10, 60),
    ),
    channel(
        "ALFAMART",
        "Alfamart",
        STORE,
        "",
        3500,
        "0",
        (10_000, 2_500_000),
        (60, 4320),
    ),
    channel(
        "INDOMARET",
        "Indomaret",
        STORE,
        "",
        3500,
        "0",
        (10_000, 2_500_000),
        (60, 4320),
    ),
    channel("OVO", "OVO", WALLET, "", 0, "3", (1000, 2_000_000), (0, 0)),
    channel("DANA", "DANA", WALLET, "", 0, "3", (1000, 2_000_000), (0, 0)),
    channel("SHOPEEPAY", "ShopeePay", WALLET, "", 0, "3", (1000, 2_000_000), (0, 0)),
];

/// title, link, gradient from, gradient to, active.
type BannerRow = (&'static str, &'static str, [u8; 3], [u8; 3], bool);

const BANNERS: [BannerRow; 3] = [
    ("What's new this month", "/news", [37, 99, 235], [124, 58, 237], true),
    (
        "Verify your identity",
        "/settings/kyc",
        [13, 148, 136],
        [37, 99, 235],
        true,
    ),
    (
        "Year-end promo (ended)",
        "https://example.com/promo",
        [220, 38, 38],
        [234, 179, 8],
        false,
    ),
];

/// One article: published `live` days ago (negative = scheduled that many
/// days ahead, None = draft), written `written` days ago.
struct Story {
    title: &'static str,
    body: &'static str,
    format: &'static str,
    live: Option<i64>,
    written: i64,
}

const NEWS: [Story; 8] = [
    Story {
        title: "Team roles explained",
        body: "Dear members,\n\nOwners can now give each member a role: admin, editor or viewer. Admins manage members and settings; viewers can only look.",
        format: FORMAT_TEXT,
        live: Some(60),
        written: 61,
    },
    Story {
        title: "How identity verification works",
        body: "<h2>Why we verify</h2><p>Verified members get <strong>higher limits</strong> and faster support.</p><h2>What you need</h2><ul><li>A photo of your national ID card, passport or driver's license</li><li>A selfie holding that document</li></ul><p style=\"text-align: center\">Open <a href=\"/settings/kyc\">Account → Identity</a> to start.</p>",
        format: FORMAT_HTML,
        live: Some(30),
        written: 31,
    },
    Story {
        title: "New: sign-in alerts for unknown devices",
        body: "Dear members,\n\nWhen your account is used from a browser you have never used before, we send you an email with a link to sign that device out.",
        format: FORMAT_TEXT,
        live: Some(16),
        written: 17,
    },
    Story {
        title: "Two-factor authentication is available",
        body: "Dear members,\n\nYou can now protect your account with an authenticator app. Open Account → Security to switch it on.",
        format: FORMAT_TEXT,
        live: Some(9),
        written: 10,
    },
    Story {
        title: "Scheduled maintenance this weekend",
        body: "Dear members,\n\nWe will upgrade our servers on Saturday between 01:00 and 03:00 UTC. The app may be unavailable for a few minutes during that window.\n\nNo action is needed on your side.",
        format: FORMAT_TEXT,
        live: Some(4),
        written: 5,
    },
    Story {
        title: "Plans and billing are coming",
        body: "<p>We are preparing <em>paid plans</em> with more seats and API access. Your current team stays on the free plan until you choose otherwise.</p>",
        format: FORMAT_HTML,
        live: Some(-3),
        written: 2,
    },
    Story {
        title: "Welcome to the new dashboard",
        body: "Dear members,\n\nThe dashboard now shows announcements and the latest news right where you start your day.\n\nThank you for being with us.",
        format: FORMAT_TEXT,
        live: Some(1),
        written: 2,
    },
    Story {
        title: "Draft: holiday support hours",
        body: "Dear members,\n\nDuring the holidays support answers within two working days.",
        format: FORMAT_TEXT,
        live: None,
        written: 0,
    },
];

impl Demo {
    /// The root admin, an operations admin who does the daily work (KYC
    /// reviews, news) and a former admin who is suspended (D8).
    pub(super) fn plan_admins(&mut self) {
        for (key, name, email, locale, joined, last_login, suspended) in [
            ("root", "Root", "admin@saas.test", "en", 90, 0, None),
            ("ops", "Sari Operasional", "ops@saas.test", "id", 89, 0, None),
            (
                "former",
                "Bayu Mantan Admin",
                "former@saas.test",
                "id",
                89,
                61,
                Some(60),
            ),
        ] {
            let joined = self.ago(joined, 8, 30);
            let last_login = self.ago(last_login, 8, 55);
            let suspended = suspended.map(|days| self.ago(days, 10, 0));
            self.at(joined, move |d| {
                Box::pin(async move {
                    let admin = create!(Admin {
                        name: name,
                        email: email,
                        locale: locale,
                        email_verified_at: joined,
                        last_login_at: last_login,
                        suspended_at: suspended,
                        created_at: joined,
                        updated_at: joined,
                    })
                    .await?;
                    d.admins.insert(key, admin);
                    Ok(())
                })
            });
        }
    }

    /// Plans (the free default, two on sale, an archived legacy plan a team
    /// still remembers, D25), payment channels (one switched off for
    /// maintenance), banners (two live, one off, D22) and news in every
    /// state — published as text or rich HTML, draft and scheduled (D23).
    pub(super) fn plan_catalog(&mut self) {
        self.plan_plans();
        self.plan_channels();
        self.plan_banners();
        self.plan_articles();
    }

    fn plan_plans(&mut self) {
        let plans = [
            ("free", "Free", "For getting started.", (0, 0), true, 2, false),
            ("pro", "Pro", "For growing teams.", (99_000, 990_000), true, 10, true),
            (
                "business",
                "Business",
                "For larger teams with integrations.",
                (299_000, 2_990_000),
                true,
                50,
                true,
            ),
            (
                "starter",
                "Starter (legacy)",
                "No longer sold; kept for teams that had it.",
                (49_000, 490_000),
                false,
                5,
                false,
            ),
        ];
        for (order, (code, name, description, (monthly, yearly), active, invites, api)) in plans.into_iter().enumerate()
        {
            let at = self.ago(90, 10, order as i64);
            let input = PlanInput {
                code: code.into(),
                name: name.into(),
                description: description.into(),
                price_monthly: monthly,
                price_yearly: yearly,
                sort_order: order as i64,
                active,
                default: code == "free",
                entitlements: Entitlements {
                    limits: BTreeMap::from([(LIMIT_TEAM_INVITES.to_string(), invites)]),
                    allows: BTreeMap::from([("api".to_string(), api)]),
                },
            };
            self.at(at, move |d| {
                Box::pin(async move {
                    let id = plans::save_plan(&input, None).await?;
                    created("plans", id, at).await?;
                    let plan = Plan::find(id).await?.ok_or_else(|| missing(code))?;
                    d.plans.insert(code, plan);
                    Ok(())
                })
            });
        }
    }

    fn plan_channels(&mut self) {
        for (order, row) in CHANNELS.iter().enumerate() {
            let at = self.ago(88, 11, order as i64);
            let input = ChannelInput {
                code: row.code.into(),
                name: row.name.into(),
                description: row.description.into(),
                group: row.group.into(),
                gateway: "tripay".into(),
                gateway_code: row.code.into(),
                fee_flat: row.flat,
                fee_percent: row.percent.into(),
                fee_min: 0,
                fee_max: 0,
                min_amount: row.min,
                max_amount: row.max,
                expiry_min: row.expiry.0,
                expiry_max: row.expiry.1,
                icon: String::new(),
                icon_upload: None,
                sort_order: order as i64,
                active: row.active,
            };
            self.at(at, move |_| {
                Box::pin(async move {
                    let id = plans::save_channel(&input, None).await?;
                    created("payment_channels", id, at).await
                })
            });
        }
    }

    fn plan_banners(&mut self) {
        for (order, (title, link, from, to, active)) in BANNERS.into_iter().enumerate() {
            let at = self.ago(80 - order as i64 * 20, 9, 0);
            self.at(at, move |_| {
                Box::pin(async move {
                    let input = BannerInput {
                        title: title.into(),
                        link_url: link.into(),
                        sort_order: order as i64,
                        active,
                        image: Some(gradient_png(from, to)),
                    };
                    let banner = content::create_banner(input).await?;
                    created("banners", banner.id, at).await
                })
            });
        }
    }

    fn plan_articles(&mut self) {
        for (index, story) in NEWS.iter().enumerate() {
            let live = match story.live {
                Some(days) if days < 0 => Some(midnight(self.ahead(-days)) + SignedDuration::from_hours(9)),
                Some(days) => Some(self.ago(days, 9, 0)),
                None => None,
            };
            self.articles.push(Article {
                title: story.title,
                live,
                id: None,
            });
            let written = self.ago(story.written, 15, 0);
            self.at(written, move |d| {
                Box::pin(async move {
                    let input = NewsInput {
                        title: story.title.into(),
                        body: story.body.into(),
                        format: story.format,
                        publish: live.is_some(),
                        published_at: live
                            .map(|at| at.strftime("%Y-%m-%dT%H:%M").to_string())
                            .unwrap_or_default(),
                    };
                    let article = content::create_news(d.admin("ops")?, &input, "UTC").await?;
                    created("news", article.id, written).await?;
                    d.articles[index].id = Some(article.id);
                    Ok(())
                })
            });
        }
    }
}

/// A 1200×500 diagonal gradient (a placeholder banner).
fn gradient_png(from: [u8; 3], to: [u8; 3]) -> Vec<u8> {
    let (width, height) = (1200usize, 500usize);
    let mix = |a: u8, b: u8, t: f64| (a as f64 + (b as f64 - a as f64) * t) as u8;
    let mut rgb = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            let t = (x as f64 / width as f64 + y as f64 / height as f64) / 2.0;
            rgb.extend((0..3).map(|c| mix(from[c], to[c], t)));
        }
    }
    png::encode(width as u32, height as u32, &rgb)
}

/// A placeholder photo: a tinted background with a pale card (the ID
/// document) or a pale oval (the selfie).
pub(super) fn card_png(tint: [u8; 3], selfie: bool) -> Vec<u8> {
    let (width, height) = if selfie { (480i64, 640i64) } else { (640, 400) };
    let pale = [245, 245, 240];
    let photo = [200, 200, 195];
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            let mut color = tint;
            if selfie {
                let dx = (x - width / 2) as f64 / 150.0;
                let dy = (y - height / 2 + 40) as f64 / 190.0;
                if dx * dx + dy * dy <= 1.0 {
                    color = pale;
                }
            } else if x > 40 && x < width - 40 && y > 40 && y < height - 40 {
                color = if y < 100 { tint } else { pale };
                if x > 70 && x < 230 && y > 130 && y < 330 {
                    color = photo;
                }
            }
            rgb.extend(color);
        }
    }
    png::encode(width as u32, height as u32, &rgb)
}
