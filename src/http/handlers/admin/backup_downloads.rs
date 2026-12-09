//! `GET /admin/backups/{backup}/download`: a self-contained zip of the
//! backup, its uploads put back inside, whatever the disk.

use laravel::auth::Authenticated;
use laravel::http::Download;
use laravel::prelude::*;

use crate::http::handlers::admin::backups;
use crate::models::Admin;
use crate::services::backup;

pub async fn show(
    Authenticated(admin): Authenticated<Admin>,
    Params(name): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    match backup::has(&name).await {
        Ok(true) => {}
        Ok(false) => laravel::abort!(404),
        Err(error) => {
            tracing::error!("download backup: {error}");
            laravel::abort!(404);
        }
    }
    backups::log(&request, &admin, "admin.backup_downloaded", Some(&name)).await?;
    let mut response = Download::try_stream(name.clone(), backup::export_stream(name)).into_response();
    response
        .headers_mut()
        .insert("cache-control", laravel::http::HeaderValue::from_static("no-store"));
    Ok(response)
}
