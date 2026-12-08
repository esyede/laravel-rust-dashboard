//! `POST /admin/users/{user}/export`: the member's data bundle (PRD M13-3, I17).

use laravel::auth::Authenticated;
use laravel::http::Download;
use laravel::prelude::*;

use crate::models::{Admin, User};
use crate::services::{accounts, activity};

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    Params(user_id): Params<u64>,
    request: Request,
) -> laravel::Result<Download> {
    let Some(user) = User::find(user_id).await? else {
        laravel::abort!(404);
    };
    activity::log_admin(&request, admin.id, activity::Entry::on_user("user.exported", user.id)).await;
    let bundle = serde_json::to_vec_pretty(&accounts::export(&user).await?)?;
    Ok(Download::new(format!("user-{}-data.json", user.id), bundle))
}
