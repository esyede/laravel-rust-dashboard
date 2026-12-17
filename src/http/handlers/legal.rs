//! Public terms and privacy pages, from `resources/views/legal/*.{locale}.tmpl`.

use laravel::prelude::*;
use laravel::view::{Html, View};

use crate::services::{settings::Settings, site_pages};

use super::site;

async fn page(request: &Request, name: &str, title_key: &str) -> laravel::Result<View> {
    let settings = Settings::load().await.unwrap_or_default();
    let locale = site::locale(request, &settings).await;
    let file = |locale: &str| {
        laravel::config()
            .app
            .resource_path(format!("views/legal/{name}.{locale}.tmpl"))
    };
    let body = std::fs::read_to_string(file(&locale)).or_else(|_| std::fs::read_to_string(file("en")))?;
    Ok(view("legal.show", data! { title_key }).with_html("body", Html::raw(body)))
}

pub async fn terms(request: Request) -> laravel::Result<View> {
    let settings = Settings::load().await.unwrap_or_default();
    let locale = site::locale(&request, &settings).await;
    Ok(
        view("legal.show", data! { title_key => "site.terms_title", terms => true })
            .with_html("body", Html::raw(site_pages::terms(&settings, &locale))),
    )
}

pub async fn privacy(request: Request) -> laravel::Result<View> {
    page(&request, "privacy", "ui.footer.privacy").await
}
