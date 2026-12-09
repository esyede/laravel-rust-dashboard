//! `GET /admin/logs/{file}/download`: the whole log file.

use laravel::auth::Authenticated;
use laravel::http::File;
use laravel::prelude::*;

use crate::models::Admin;
use crate::services::{activity, log_files};

pub async fn show(
    Authenticated(admin): Authenticated<Admin>,
    Params(name): Params<String>,
    request: Request,
) -> laravel::Result<File> {
    let Some(path) = log_files::resolve(&name) else {
        laravel::abort!(404);
    };
    let entry = activity::Entry::panel("admin.log_downloaded").with(serde_json::json!({ "file": name }));
    activity::log_admin(&request, admin.id, entry).await;
    // Streamed from disk, as plain text: a large log is never held in memory.
    Ok(File::download(path)
        .name(name)
        .content_type("text/plain; charset=utf-8"))
}
