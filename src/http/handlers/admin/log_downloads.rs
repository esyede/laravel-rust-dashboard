//! `GET /admin/logs/{file}/download`: the whole log file (PRD M8-3).

use laravel::auth::Authenticated;
use laravel::http::File;
use laravel::prelude::*;

use crate::models::Admin;
use crate::services::log_files;

pub async fn show(Authenticated(_admin): Authenticated<Admin>, Params(name): Params<String>) -> laravel::Result<File> {
    let Some(path) = log_files::resolve(&name) else {
        laravel::abort!(404);
    };
    // Streamed from disk, as plain text: a large log is never held in memory.
    Ok(File::download(path)
        .name(name)
        .content_type("text/plain; charset=utf-8"))
}
