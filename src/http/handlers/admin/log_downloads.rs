//! `GET /admin/logs/{file}/download`: the whole log file (PRD M8-3).

use laravel::auth::Authenticated;
use laravel::http::Download;
use laravel::prelude::*;

use crate::models::Admin;
use crate::services::log_files;

pub async fn show(
    Authenticated(_admin): Authenticated<Admin>,
    Params(name): Params<String>,
) -> laravel::Result<Download> {
    let Some(path) = log_files::resolve(&name) else {
        laravel::abort!(404);
    };
    Ok(Download::new(name, tokio::fs::read(path).await?))
}
