//! `GET /settings/export`: the member's data as a JSON download (M13).

use laravel::auth::Authenticated;
use laravel::http::{Download, Request};

use crate::models::User;
use crate::services::settings::Settings;
use crate::services::{accounts, activity};

pub async fn show(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Download> {
    if !Settings::load().await?.feature("data_export") {
        laravel::abort!(404);
    }
    activity::log(&request, user.id, activity::Entry::user("user.exported", user.id)).await;
    let bundle = serde_json::to_vec_pretty(&accounts::export(&user).await?)?;
    Ok(Download::new("user-data.json", bundle))
}
