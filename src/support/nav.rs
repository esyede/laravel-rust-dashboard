//! Sidebar navigation of the member shell. Labels are lang keys, translated
//! in the template.

use std::collections::HashMap;

use serde::Serialize;

use crate::services::applications::App;

/// The team the sidebar links into.
pub struct TeamNav {
    pub id: u64,
    pub is_owner: bool,
    pub can_manage_settings: bool,
    /// The API is on and the team's plan includes it.
    pub api_allowed: bool,
    /// The applications the team may switch on, and those it did.
    pub apps_available: bool,
    pub apps: Vec<&'static App>,
}

#[derive(Serialize)]
pub struct NavItem {
    pub href: String,
    pub label: &'static str,
    pub icon: &'static str,
    pub active: bool,
    pub badge: i64,
    /// Set: a treeview parent, open while one of its children is active.
    pub children: Vec<NavItem>,
}

#[derive(Serialize)]
pub struct NavGroup {
    pub label: &'static str,
    pub items: Vec<NavItem>,
}

/// Whether `href` is the current page or one of its sub-pages.
pub fn is_active(path: &str, href: &str) -> bool {
    path == href || path.starts_with(&format!("{}/", href.trim_end_matches('/')))
}

fn item(path: &str, href: impl Into<String>, label: &'static str, icon: &'static str) -> NavItem {
    let href = href.into();
    NavItem {
        active: is_active(path, &href),
        href,
        label,
        icon,
        badge: 0,
        children: Vec::new(),
    }
}

fn group(label: &'static str, icon: &'static str, children: Vec<NavItem>) -> NavItem {
    NavItem {
        href: String::new(),
        label,
        icon,
        active: children.iter().any(|child| child.active),
        badge: 0,
        children,
    }
}

/// The member sidebar.
pub fn member(path: &str, unread: i64, features: &HashMap<&str, bool>, team: Option<&TeamNav>) -> Vec<NavGroup> {
    let enabled = |key: &str| features.get(key).copied().unwrap_or(false);
    let mut workspace = match team {
        Some(team) => vec![item(
            path,
            format!("/teams/{}/dashboard", team.id),
            "ui.nav.dashboard",
            "dashboard",
        )],
        None => vec![item(path, "/teams/create", "ui.nav.create_team", "plus")],
    };
    if enabled("news") {
        workspace.push(item(path, "/news", "ui.nav.news", "megaphone"));
    }

    let mut account = vec![item(path, "/settings/profile", "ui.account.profile", "user")];
    for (feature, href, label, icon) in [
        ("two_factor", "/settings/two-factor", "ui.account.security", "shield"),
        ("devices", "/settings/devices", "ui.account.devices", "desktop"),
        ("kyc", "/settings/kyc", "ui.account.kyc", "id-card"),
    ] {
        if enabled(feature) {
            account.push(item(path, href, label, icon));
        }
    }
    if enabled("notifications") {
        account.push(NavItem {
            badge: unread,
            ..item(path, "/notifications", "ui.account.notifications", "bell")
        });
    }

    let mut groups = vec![NavGroup {
        label: "ui.nav.workspace",
        items: workspace,
    }];
    if let Some(team) = team {
        let url = |rest: &str| format!("/teams/{}{rest}", team.id);
        let mut items = vec![
            item(path, url("/settings/members"), "ui.nav.members", "users"),
            item(path, url("/settings/general"), "ui.nav.settings", "cog"),
        ];
        if enabled("billing") && team.is_owner {
            items.push(item(path, url("/billing"), "ui.nav.billing", "credit-card"));
        }
        if team.api_allowed && team.can_manage_settings {
            items.push(item(path, url("/settings/api"), "ui.nav.api", "key"));
        }
        groups.push(NavGroup {
            label: "ui.nav.team_group",
            items,
        });
        if team.apps_available {
            let mut apps: Vec<NavItem> = team
                .apps
                .iter()
                .map(|app| item(path, app.url(team.id), app.name, app.icon))
                .collect();
            apps.push(item(path, url("/apps"), "ui.nav.app_catalog", "th-large"));
            groups.push(NavGroup {
                label: "ui.nav.apps",
                items: apps,
            });
        }
    }
    groups.push(NavGroup {
        label: "ui.nav.account",
        items: account,
    });
    groups
}

pub fn scoped_admin(
    path: &str,
    features: &HashMap<&str, bool>,
    admin: &crate::models::Admin,
    two_factor: bool,
) -> Vec<NavGroup> {
    let mut items = Vec::new();
    if let Some((_, url, label, icon)) = admin
        .section()
        .filter(|(feature, ..)| features.get(feature) == Some(&true))
    {
        items.push(item(path, url, label, icon));
    }
    if two_factor {
        items.push(item(
            path,
            "/admin/settings/two-factor",
            "settings.two_factor.title",
            "lock",
        ));
    }
    vec![NavGroup {
        label: "ui.admin.manage",
        items,
    }]
}

/// The admin panel sidebar.
pub fn admin(path: &str, features: &HashMap<&str, bool>, kyc_pending: i64) -> Vec<NavGroup> {
    let enabled = |key: &str| features.get(key).copied().unwrap_or(false);
    let mut manage = vec![
        item(path, "/admin/users", "ui.admin.users", "users"),
        item(path, "/admin/teams", "ui.admin.teams", "briefcase"),
    ];
    if enabled("kyc") {
        let mut kyc = item(path, "/admin/kyc", "ui.admin.kyc", "id-card");
        kyc.badge = kyc_pending;
        manage.push(kyc);
    }
    let mut content = vec![item(path, "/admin/public-pages", "site.admin.title", "align-left")];
    if enabled("banners") {
        content.push(item(path, "/admin/banners", "ui.admin.banners", "image"));
    }
    if enabled("news") {
        content.push(item(path, "/admin/news", "ui.admin.news", "megaphone"));
    }
    let billing = if enabled("billing") {
        vec![
            item(path, "/admin/billing/plans", "ui.admin.billing_plans", "credit-card"),
            item(path, "/admin/billing/channels", "ui.admin.billing_channels", "layers"),
            item(
                path,
                "/admin/billing/subscriptions",
                "ui.admin.billing_subscriptions",
                "users",
            ),
            item(
                path,
                "/admin/billing/invoices",
                "ui.admin.billing_invoices",
                "file-text-o",
            ),
        ]
    } else {
        Vec::new()
    };
    let mut logs = vec![
        item(path, "/admin/activity-logs", "ui.admin.activity_logs", "circle-o"),
        item(path, "/admin/failed-jobs", "ui.admin.failed_jobs", "circle-o"),
        item(path, "/admin/mail-logs", "ui.admin.mail_logs", "circle-o"),
    ];
    if enabled("log_viewer") {
        logs.push(item(path, "/admin/logs", "ui.admin.logs", "circle-o"));
    }
    let mut system = vec![group(
        "ui.admin.settings",
        "cog",
        vec![
            item(path, "/admin/settings", "ui.admin.settings_system", "circle-o"),
            item(path, "/admin/features", "ui.admin.features", "circle-o"),
            item(path, "/admin/applications", "ui.admin.applications", "circle-o"),
        ],
    )];
    if enabled("backup") {
        system.push(item(path, "/admin/backups", "ui.admin.backups", "archive"));
    }
    if enabled("mcp") {
        system.push(item(path, "/admin/mcp", "ui.admin.mcp", "terminal"));
    }
    system.push(group("ui.admin.logs_group", "file-text-o", logs));
    vec![
        NavGroup {
            label: "ui.admin.overview",
            items: vec![item(path, "/admin/dashboard", "ui.admin.dashboard", "dashboard")],
        },
        NavGroup {
            label: "ui.admin.manage",
            items: manage,
        },
        NavGroup {
            label: "ui.admin.content",
            items: content,
        },
        NavGroup {
            label: "ui.admin.billing",
            items: billing,
        },
        NavGroup {
            label: "ui.admin.system",
            items: system,
        },
    ]
}

/// Up to two initials for the avatar.
pub fn initials(name: &str) -> String {
    let out: String = name
        .split([' ', '@', '.'])
        .filter_map(|part| part.chars().next())
        .flat_map(char::to_uppercase)
        .take(2)
        .collect();
    if out.is_empty() { "?".into() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_sub_pages_only() {
        assert!(is_active("/settings/profile", "/settings/profile"));
        assert!(is_active("/settings/profile/email", "/settings/profile"));
        assert!(!is_active("/settings/profiles", "/settings/profile"));
    }

    #[test]
    fn takes_two_initials() {
        assert_eq!(initials("taylor otwell"), "TO");
        assert_eq!(initials("demo@saas.test"), "DS");
        assert_eq!(initials(""), "?");
    }
}
