use laravel::db::{self, col};
use laravel::http::{Next, middleware};
use laravel::prelude::*;

use super::current_admin;
use crate::models::{Admin, Notification, User};
use crate::services::settings::Settings;
use crate::services::team::{self, Permissions};
use crate::services::{admin_auth, applications};
use crate::support::{lang, nav, timezones};

/// Shares what every page needs: locale, app name, the signed-in member
/// with the sidebar, and the one-shot flash messages translated in the
/// page's locale.
#[middleware]
pub async fn share_page(request: Request, next: Next) -> Response {
    // Release the page context's stack frame before polling the route handler.
    share_page_data(&request).await;
    next.run(request).await
}

async fn share_page_data(request: &Request) {
    let path = request.path().to_string();
    // The panel shows the admin, never a member signed in alongside.
    let in_panel = path == "/admin" || path.starts_with("/admin/");
    let user = if in_panel {
        None
    } else {
        member_or_suspended_notice(request).await
    };
    let settings = Settings::load().await.unwrap_or_else(|error| {
        tracing::error!(%error, "settings could not be loaded; using defaults");
        Settings::default()
    });
    let locale = match (settings.locked_locale(), &user) {
        (Some(locked), _) => locked,
        (None, Some(user)) => lang::normalize(&user.locale).to_string(),
        (None, None) => resolve_locale(request).await,
    };
    let features = settings.features();

    laravel::view::share("locale", &locale);
    laravel::view::share("app_name", settings.string("app.name"));
    laravel::view::share("signup_open", settings.bool("auth.signup_enabled"));
    laravel::view::share("faq_visible", settings.bool(crate::services::site_pages::FAQ_VISIBLE));
    laravel::view::share("locale_locked", settings.bool("app.lock_locale"));
    laravel::view::share("timezone_locked", settings.bool("app.lock_timezone"));
    laravel::view::share("path", &path);
    laravel::view::share("features", &features);
    // Pages read without a session (the legal pages) have no token.
    laravel::view::share(
        "csrf",
        request.session().map(|session| session.token()).unwrap_or_default(),
    );
    laravel::view::share("live_reload", crate::http::handlers::live_reload::enabled());

    if in_panel && let Some(admin) = current_admin(request).await {
        let display_name = if admin.name.is_empty() {
            admin.email.clone()
        } else {
            admin.name.clone()
        };
        laravel::view::share("is_admin", true);
        laravel::view::share("user_email", &admin.email);
        laravel::view::share("user_initials", nav::initials(&display_name));
        laravel::view::share("display_name", &display_name);
        laravel::view::share("unread", 0);
        laravel::view::share(
            "tz",
            timezones::display_zone("", &settings.string("app.display_timezone")),
        );
        laravel::view::share(
            "nav",
            if admin.is_platform_operator() {
                nav::admin(
                    &path,
                    &features,
                    if settings.feature("kyc") {
                        crate::services::kyc::pending_count().await
                    } else {
                        0
                    },
                )
            } else {
                nav::scoped_admin(
                    &path,
                    &features,
                    &admin,
                    settings.admin_mfa_required()
                        || settings.bool("security.two_factor_enabled")
                        || admin.totp_confirmed_at.is_some(),
                )
            },
        );
    }

    // An image shows no sidebar; its error page is the guest card.
    if let Some(user) = &user
        && !is_content_image(&path)
    {
        let (latest, unread) = if settings.feature("notifications") {
            Box::pin(bell(user.id)).await
        } else {
            (Vec::new(), 0)
        };
        let display_name = if user.name.is_empty() {
            user.email.clone()
        } else {
            user.name.clone()
        };
        laravel::view::share("user_name", &user.name);
        laravel::view::share("user_email", &user.email);
        laravel::view::share("user_initials", nav::initials(&display_name));
        laravel::view::share("display_name", &display_name);
        laravel::view::share("unread", unread);
        laravel::view::share("onboarded", !crate::services::auth::needs_onboarding(user));
        laravel::view::share("tz", settings.member_zone(&user.timezone));
        if settings.feature("notifications") {
            laravel::view::share("latest_notifications", latest);
        }
        if settings.feature("kyc") {
            let status = crate::services::kyc::latest(user)
                .await
                .ok()
                .flatten()
                .map_or("none".to_string(), |row| row.status);
            laravel::view::share("kyc_status", status);
        }
        // A team page shows its own team; elsewhere the member's current one.
        let membership = match team_in_path(&path) {
            Some(id) => Box::pin(team::membership(user, id)).await.ok().flatten(),
            None => None,
        };
        let membership = match membership {
            Some(membership) => Some(membership),
            None => team::team_and_role_of(user).await.ok().flatten(),
        };
        let teams = Box::pin(team::my_teams(user)).await.unwrap_or_default();
        let switcher: Vec<serde_json::Value> = teams
            .iter()
            .map(|t| {
                serde_json::json!({
                    "id": t.id,
                    "name": t.name,
                    "current": membership.as_ref().is_some_and(|(current, _)| current.id == t.id),
                })
            })
            .collect();
        laravel::view::share("my_teams", switcher);
        laravel::view::share("can_create_team", team::can_create_team(user).await.unwrap_or(false));
        let api_allowed = match &membership {
            Some((team, _)) => crate::services::entitlements::team_allows(team, "api")
                .await
                .unwrap_or(false),
            None => false,
        };
        let (apps_available, apps) = match &membership {
            Some((team, _)) => team_apps(team).await,
            None => (false, Vec::new()),
        };
        let team_nav = membership.as_ref().map(|(team, role)| nav::TeamNav {
            id: team.id,
            is_owner: role == team::ROLE_OWNER,
            can_manage_settings: Permissions::of(role).manage_settings,
            api_allowed,
            apps_available,
            apps,
        });
        if let Some((team, role)) = &membership {
            laravel::view::share("current_team", team);
            laravel::view::share("current_role", role);
        }
        laravel::view::share("nav", nav::member(&path, unread, &features, team_nav.as_ref()));
        if let Some(admin_id) = request
            .session()
            .ok()
            .and_then(|session| session.get::<u64>(admin_auth::IMPERSONATOR_KEY))
            && let Ok(Some(admin)) = Admin::find(admin_id).await
        {
            let admin_name = if admin.name.is_empty() { admin.email } else { admin.name };
            laravel::view::share("impersonator", admin_name);
        }
    }

    if let Ok(session) = request.session() {
        for (key, shared) in [("flash.success", "flash_success"), ("flash.error", "flash_error")] {
            if let Some(message) = session.get::<String>(key) {
                laravel::view::share(shared, lang::get(&locale, &message));
            }
        }
    }
}

/// Whether the team may switch any application on, and the ones working.
async fn team_apps(team: &crate::models::Team) -> (bool, Vec<&'static applications::App>) {
    let available = applications::available(team).await.unwrap_or_else(|error| {
        tracing::error!(%error, "team applications could not be loaded");
        Vec::new()
    });
    let switched_on = applications::switched_on(team).await.unwrap_or_default();
    let enabled = available
        .iter()
        .copied()
        .filter(|app| switched_on.iter().any(|key| key == app.key))
        .collect();
    (!available.is_empty(), enabled)
}

struct WithUnread(Notification, i64);

impl db::FromRow for WithUnread {
    fn from_row(row: &db::Row) -> laravel::Result<Self> {
        Ok(Self(Notification::from_row(row)?, row.try_get("unread")?))
    }
}

/// The latest notifications and how many are unread, in one query: every
/// member page asks.
async fn bell(user_id: u64) -> (Vec<Notification>, i64) {
    let unread = db::table("notifications")
        .select([col("*").count()])
        .filter(col("user_id").eq(user_id) & col("read_at").is_null());
    let rows: laravel::Result<Vec<WithUnread>> = db::table("notifications")
        .select(("notifications.*", unread.alias("unread")))
        .filter(col("user_id").eq(user_id))
        .order_by(col("id").desc())
        .limit(5)
        .get()
        .await;
    let rows = rows.unwrap_or_else(|error| {
        tracing::error!(%error, "notifications could not be read");
        Vec::new()
    });
    let unread = rows.first().map_or(0, |row| row.1);
    (rows.into_iter().map(|row| row.0).collect(), unread)
}

/// The locked locale, else the session's choice (set by `/locale/{locale}`
/// or at login), else the default locale setting.
pub async fn resolve_locale(request: &Request) -> String {
    match request.session() {
        Ok(session) => session_locale(session).await,
        Err(_) => default_locale().await,
    }
}

pub async fn session_locale(session: &Session) -> String {
    let settings = Settings::load().await.unwrap_or_default();
    if let Some(locked) = settings.locked_locale() {
        return locked;
    }
    match session.get::<String>("locale") {
        Some(chosen) => lang::normalize(&chosen).to_string(),
        None => settings.default_locale(),
    }
}

async fn default_locale() -> String {
    Settings::load().await.unwrap_or_default().default_locale()
}

/// The signed-in member. A member suspended since signing in is signed out
/// by the guard; say why on the login page.
async fn member_or_suspended_notice(request: &Request) -> Option<User> {
    // The framework guard's session entry; read only to tell a suspension
    // from an ordinary expiry.
    let stored = request
        .session()
        .ok()
        .and_then(|session| session.get::<serde_json::Value>("_auth.web"))
        .and_then(|stored| stored["id"].as_u64());
    let user = request.user::<User>().await.ok().flatten();
    if user.is_none()
        && let Some(id) = stored
        && User::find(id)
            .await
            .ok()
            .flatten()
            .is_some_and(|u| u.suspended_at.is_some())
        && let Ok(session) = request.session()
    {
        session.flash("flash.error", "auth.suspended");
    }
    user
}

/// `5` for `/teams/5/…`.
fn team_in_path(path: &str) -> Option<u64> {
    path.strip_prefix("/teams/")?.split('/').next()?.parse().ok()
}

/// `/media/news/{file}` and `/banners/{banner}/image`.
fn is_content_image(path: &str) -> bool {
    path.starts_with(crate::services::content::NEWS_IMAGE_PATH)
        || (path.starts_with("/banners/") && path.ends_with("/image"))
}

#[cfg(test)]
mod tests {
    use super::is_content_image;

    #[test]
    fn only_content_images_skip_the_sidebar() {
        assert!(is_content_image("/media/news/a.png"));
        assert!(is_content_image("/banners/5/image"));
        assert!(!is_content_image("/news/5"));
        assert!(!is_content_image("/teams/5/dashboard"));
        assert!(!is_content_image("/admin/banners/5/image"));
    }
}
