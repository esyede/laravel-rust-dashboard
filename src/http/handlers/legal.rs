//! Public terms and privacy pages (M13-1), from `resources/views/legal/*.{locale}.tmpl`.

use laravel::prelude::*;
use laravel::view::{Html, View};

use crate::http::middleware::resolve_locale;

async fn page(request: &Request, name: &str, title_key: &str) -> laravel::Result<View> {
    let locale = resolve_locale(request).await;
    let file = |locale: &str| {
        laravel::config()
            .app
            .resource_path(format!("views/legal/{name}.{locale}.tmpl"))
    };
    let body = std::fs::read_to_string(file(&locale)).or_else(|_| std::fs::read_to_string(file("en")))?;
    Ok(view("legal.show", data! { title_key, wide => true }).with_html("body", Html::raw(body)))
}

pub async fn terms(request: Request) -> laravel::Result<View> {
    page(&request, "terms", "ui.footer.terms").await
}

pub async fn privacy(request: Request) -> laravel::Result<View> {
    page(&request, "privacy", "ui.footer.privacy").await
}
