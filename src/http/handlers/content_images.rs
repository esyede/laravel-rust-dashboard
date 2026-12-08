//! Content images members load: news editor images (`/media/news/{file}`)
//! and active banners (`/banners/{banner}/image`).

use laravel::prelude::*;

use crate::models::Banner;
use crate::services::content;
use crate::support::images;

pub async fn news(Params(file): Params<String>) -> laravel::Result<Response> {
    match content::news_image(&file).await {
        Some((data, mime)) => Ok(images::immutable(data, mime)),
        None => laravel::abort!(404),
    }
}

pub async fn banner(Params(id): Params<u64>) -> laravel::Result<Response> {
    let Some(row) = Banner::find(id).await?.filter(|row| row.is_active) else {
        laravel::abort!(404);
    };
    match content::banner_image(&row).await {
        Ok(data) => Ok(images::immutable(data, &row.image_mime)),
        Err(error) => {
            tracing::error!(%error, "banner image");
            laravel::abort!(404)
        }
    }
}
