use laravel::prelude::*;
use laravel::view::View;

use crate::http::middleware::resolve_locale;
use crate::models::User;
use crate::services::{settings::Settings, site_pages};
use crate::support::lang;

pub async fn home(request: Request) -> View {
    let settings = Settings::load().await.unwrap_or_default();
    let mut questions = if settings.bool(site_pages::FAQ_VISIBLE) {
        site_pages::questions(&settings, &locale(&request, &settings).await)
    } else {
        Vec::new()
    };
    questions.truncate(3);
    view("site.home", data! { questions })
}

pub async fn faq(request: Request) -> laravel::Result<View> {
    let settings = Settings::load().await?;
    if !settings.bool(site_pages::FAQ_VISIBLE) {
        laravel::abort!(404);
    }
    let locale = locale(&request, &settings).await;
    Ok(view(
        "site.faq",
        data! {
            questions => site_pages::questions(&settings, &locale),
            support_email => settings.string("app.support_email"),
        },
    ))
}

pub(super) async fn locale(request: &Request, settings: &Settings) -> String {
    if let Some(locked) = settings.locked_locale() {
        return locked;
    }
    match request.user::<User>().await.ok().flatten() {
        Some(user) => lang::normalize(&user.locale).to_owned(),
        None => resolve_locale(request).await,
    }
}
