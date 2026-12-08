//! `GET /settings/export`: the member's data as a JSON download (M13).

use laravel::auth::Authenticated;
use laravel::http::{Download, Request};

use crate::models::User;
use crate::services::{accounts, activity};

pub async fn show(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Download> {
    let bundle = serde_json::to_vec_pretty(&accounts::export(&user).await?)?;
    activity::log(&request, user.id, activity::Entry::user("user.exported", user.id)).await;
    Ok(Download::new("user-data.json", bundle))
}
