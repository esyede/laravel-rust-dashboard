//! `DELETE /admin/logs`: deletes the ticked log files at once (PRD M8-3).

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;

use crate::models::Admin;
use crate::services::{activity, log_files};

#[laravel::input]
#[validate(anyone)]
pub struct Selection {
    #[serde(default)]
    files: Vec<String>,
}

pub async fn destroy(
    Authenticated(admin): Authenticated<Admin>,
    session: Session,
    input: ValidRequest<Selection>,
) -> laravel::Result<Redirect> {
    let (selection, request) = input.into_parts();
    let mut deleted = 0;
    for name in &selection.files {
        if log_files::delete(name) {
            deleted += 1;
            let entry =
                activity::Entry::admin("admin.log_file_deleted", admin.id).with(serde_json::json!({ "file": name }));
            activity::log_admin(&request, admin.id, entry).await;
        }
    }
    if deleted > 0 {
        session.flash("flash.success", "admin.logs.deleted_many");
    } else {
        session.flash("flash.error", "admin.logs.not_found");
    }
    Ok(Redirect::to("/admin/logs"))
}
