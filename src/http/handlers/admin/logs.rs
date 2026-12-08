//! `/admin/logs`: the server log viewer (PRD M8-3, I11). Unknown names,
//! traversal attempts and other files are all a 404.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde::Serialize;

use crate::models::Admin;
use crate::services::settings::Settings;
use crate::services::{activity, log_files};

#[laravel::query]
#[derive(Serialize)]
pub struct Search {
    #[validate(max_length(255))]
    q: Option<String>,
}

pub async fn index(Authenticated(_admin): Authenticated<Admin>) -> laravel::Result<Response> {
    ensure_enabled().await?;
    let files = log_files::list();
    Ok(view("admin.logs.index", data! { files }).into_response())
}

pub async fn show(
    Authenticated(_admin): Authenticated<Admin>,
    Params(name): Params<String>,
    Query(search): Query<Search>,
) -> laravel::Result<Response> {
    ensure_enabled().await?;
    let Some(tail) = log_files::tail(&name) else {
        laravel::abort!(404);
    };
    let query = search.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let matches: Option<Vec<serde_json::Value>> = query.map(|query| {
        log_files::search(&tail.text, query)
            .into_iter()
            .map(|(line, text)| serde_json::json!({ "line": line, "text": text }))
            .collect()
    });
    Ok(view(
        "admin.logs.show",
        data! {
            name,
            content => tail.text,
            truncated => tail.truncated,
            query => query.unwrap_or_default(),
            matches,
        },
    )
    .with_header("Cache-Control", "no-store")
    .into_response())
}

pub async fn destroy(
    Authenticated(admin): Authenticated<Admin>,
    session: Session,
    Params(name): Params<String>,
    request: Request,
) -> laravel::Result<Redirect> {
    ensure_enabled().await?;
    if !log_files::delete(&name) {
        laravel::abort!(404);
    }
    let entry = activity::Entry::admin("admin.log_file_deleted", admin.id).with(serde_json::json!({ "file": name }));
    activity::log_admin(&request, admin.id, entry).await;
    session.flash("flash.success", "admin.logs.deleted");
    Ok(Redirect::to("/admin/logs"))
}

pub async fn ensure_enabled() -> laravel::Result<()> {
    if !Settings::load().await?.feature("log_viewer") {
        laravel::abort!(404);
    }
    Ok(())
}
