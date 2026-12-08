//! `GET /admin/banners/{banner}/image`: any banner's image, hidden ones
//! included.

use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::models::{Admin, Banner};
use crate::services::content;
use crate::support::images;

pub async fn show(Authenticated(_admin): Authenticated<Admin>, Params(id): Params<u64>) -> laravel::Result<Response> {
    let Some(row) = Banner::find(id).await? else {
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
