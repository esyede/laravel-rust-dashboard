//! `POST /admin/news/images`: an image dropped into the news editor; the
//! answer is its URL (JSON).

use laravel::auth::Authenticated;
use laravel::http::UploadedFile;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde_json::json;

use crate::models::Admin;
use crate::services::content;
use crate::support::lang;

#[laravel::input]
#[validate(authenticated)]
pub struct Upload {
    image: Option<UploadedFile>,
}

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<Upload>,
) -> laravel::Result<Response> {
    let (upload, _request) = input.into_parts();
    let data = match upload.image {
        Some(file) => file.bytes().await?.to_vec(),
        None => Vec::new(),
    };
    Ok(match content::store_news_image(data).await? {
        Ok(url) => Json(json!({ "url": url })).into_response(),
        Err(key) => {
            let mb = content::image_max_mb("news").await?.to_string();
            let error = lang::get_with(&admin.locale, key, &[("mb", mb)]);
            let mut response = Json(json!({ "error": error })).into_response();
            *response.status_mut() = laravel::http::StatusCode::UNPROCESSABLE_ENTITY;
            response
        }
    })
}
