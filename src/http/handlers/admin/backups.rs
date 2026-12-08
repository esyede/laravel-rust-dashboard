//! `/admin/backups`: the archives on the backup disk, "Back up now" and
//! deleting one (Go `BackupController`).

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::config::site::Site;
use crate::models::Admin;
use crate::services::backup::{self, Error};
use crate::services::settings::Settings;
use crate::services::{activity, backup_disks};
use crate::support::htmx;

const BACK: &str = "/admin/backups";

pub async fn index(Authenticated(_admin): Authenticated<Admin>) -> laravel::Result<Response> {
    let settings = Settings::load().await?;
    let zone = super::users::admin_zone().await?;
    let (rows, list_error) = match backup::list().await {
        Ok(archives) => (
            archives
                .into_iter()
                .map(|archive| json!({ "name": archive.name, "size": archive.size, "created_at": in_zone(&archive.created_at, &zone) }))
                .collect(),
            false,
        ),
        Err(error) => {
            tracing::error!("list backups: {error}");
            (Vec::new(), true)
        }
    };
    let last = backup::last().await?.filter(|last| last.error.is_some());
    Ok(view(
        "admin.backups.index",
        data! {
            disk => backup_disks::name(&settings),
            keep => settings.int("backup.keep"),
            running => backup::running().await?,
            schedule => laravel::config().section::<Site>().backup_schedule.clone(),
            rows => rows,
            list_error => list_error,
            last_error => last.as_ref().and_then(|last| last.error.clone()),
            last_at => last.map(|last| in_zone(&last.at, &zone)),
        },
    )
    .into_response())
}

pub async fn store(Authenticated(admin): Authenticated<Admin>, request: Request) -> laravel::Result<Response> {
    if let Err(error) = backup::start().await? {
        request.session()?.flash("flash.error", error.to_string());
        return Ok(htmx::location(&request, BACK));
    }
    log(&request, &admin, "admin.backup_started", None).await?;
    request.session()?.flash("flash.success", "admin.backups.started");
    Ok(htmx::location(&request, BACK))
}

pub async fn destroy(
    Authenticated(admin): Authenticated<Admin>,
    Params(name): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    match backup::delete(&name).await? {
        Ok(()) => {}
        Err(Error::NotFound) => laravel::abort!(404),
        Err(Error::Running) => {
            request.session()?.flash("flash.error", "admin.backups.busy");
            return Ok(htmx::location(&request, BACK));
        }
    }
    log(&request, &admin, "admin.backup_deleted", Some(&name)).await?;
    request.session()?.flash("flash.success", "admin.backups.deleted");
    Ok(htmx::location(&request, BACK))
}

pub async fn log(request: &Request, admin: &Admin, action: &str, file: Option<&str>) -> laravel::Result<()> {
    let mut properties = json!({ "disk": backup_disks::name(&Settings::load().await?) });
    if let Some(file) = file {
        properties["file"] = json!(file);
    }
    let entry = activity::Entry::panel(action).with(properties);
    activity::log_admin(request, admin.id, entry).await;
    Ok(())
}

/// A stored UTC "Y-m-d H:i:s" in the display zone (Go converts to
/// `AppZone()`); unchanged when it does not parse.
fn in_zone(utc: &str, zone: &str) -> String {
    laravel::time::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", utc)
        .and_then(|at| at.in_tz("UTC"))
        .and_then(|at| laravel::time::Timestamp::from(at).in_tz(zone))
        .map(|at| at.strftime("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|_| utc.to_string())
}
