//! Sidebar navigation of the member shell (Go `memberNav`). Labels are lang
//! keys, translated in the template.

use std::collections::HashMap;

use serde::Serialize;

/// The team the sidebar links into.
pub struct TeamNav {
    pub id: u64,
    pub is_owner: bool,
    pub can_manage_settings: bool,
}

#[derive(Serialize)]
pub struct NavItem {
    pub href: String,
    pub label: &'static str,
    pub icon: &'static str,
    pub active: bool,
    pub badge: i64,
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
    }
}

/// The member sidebar (Go `memberNav`).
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
        if enabled("api") && team.can_manage_settings {
            items.push(item(path, url("/settings/api"), "ui.nav.api", "key"));
        }
        groups.push(NavGroup {
            label: "ui.nav.team_group",
            items,
        });
    }
    groups.push(NavGroup {
        label: "ui.nav.account",
        items: account,
    });
    groups
}

/// The admin panel sidebar (Go `adminNav`); later milestones add their pages.
pub fn admin(path: &str, features: &HashMap<&str, bool>) -> Vec<NavGroup> {
    let mut logs = vec![item(path, "/admin/activity-logs", "ui.admin.activity_logs", "history")];
    if features.get("log_viewer").copied().unwrap_or(false) {
        logs.push(item(path, "/admin/logs", "ui.admin.logs", "file-text-o"));
    }
    vec![
        NavGroup {
            label: "ui.admin.overview",
            items: vec![item(path, "/admin/dashboard", "ui.admin.dashboard", "dashboard")],
        },
        NavGroup {
            label: "ui.admin.manage",
            items: vec![
                item(path, "/admin/users", "ui.admin.users", "users"),
                item(path, "/admin/teams", "ui.admin.teams", "briefcase"),
            ],
        },
        NavGroup {
            label: "ui.admin.logs_group",
            items: logs,
        },
        NavGroup {
            label: "ui.admin.system",
            items: vec![item(path, "/admin/settings", "ui.admin.settings", "cogs")],
        },
    ]
}

/// Up to two initials for the avatar (Go `initials`).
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
