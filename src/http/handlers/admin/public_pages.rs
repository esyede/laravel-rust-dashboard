use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::ValidRequest;

use crate::http::middleware::resolve_locale;
use crate::models::Admin;
use crate::services::{
    activity,
    settings::{self, Settings},
    site_pages,
};
use crate::support::{htmx, lang};

const BASE: &str = "/admin/public-pages";

pub async fn index() -> Redirect {
    Redirect::to(format!("{BASE}/faq-en"))
}

pub async fn show(Params(page): Params<String>) -> laravel::Result<Response> {
    let (kind, locale) = selection(&page)?;
    let settings = Settings::load().await?;
    render(&settings, kind, locale, None, None)
}

#[laravel::input]
#[validate(anyone)]
pub struct PageForm {
    content: Option<String>,
    visible: Option<String>,
}

pub async fn update(
    Authenticated(admin): Authenticated<Admin>,
    Params(page): Params<String>,
    session: Session,
    input: ValidRequest<PageForm>,
) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    let (kind, locale) = selection(&page)?;
    let settings = Settings::load().await?;
    let raw = form.content.as_deref().unwrap_or_default();
    let (key, value) = if let Some(visible) = form.visible {
        (site_pages::FAQ_VISIBLE.to_owned(), visible)
    } else {
        let (value, error) = if kind == "faq" {
            (site_pages::normalize_questions(raw), "site.admin.invalid_faq")
        } else {
            (site_pages::normalize_terms(raw), "site.admin.invalid_terms")
        };
        let Some(value) = value else {
            return render(&settings, kind, locale, Some(raw), Some(error));
        };
        (format!("site.{kind}.{locale}"), value)
    };
    let key_is_visibility = key == site_pages::FAQ_VISIBLE;
    let values = [(key, value)];
    let changed = settings.changed_keys(&values);
    if settings::update(&values).await?.is_err() {
        if key_is_visibility && htmx::is_htmx(&request) {
            laravel::abort!(422);
        }
        return render(&settings, kind, locale, Some(raw), Some("ui.errors.server"));
    }
    if !changed.is_empty() {
        let entry = activity::Entry::panel("admin.settings_changed").with(serde_json::json!({ "keys": changed }));
        activity::log_admin(&request, admin.id, entry).await;
    }
    if key_is_visibility && htmx::is_htmx(&request) {
        let response = view(
            "admin.public_page_visibility_fragment",
            data! {
                action => format!("{BASE}/{page}"),
                faq_visible => values[0].1 == "true",
            },
        )
        .into_response();
        let locale = resolve_locale(&request).await;
        return Ok(htmx::toast(
            response,
            "success",
            &lang::get(&locale, "site.admin.updated"),
        ));
    }
    session.flash("flash.success", "site.admin.updated");
    Ok(Redirect::to(format!("{BASE}/{page}")).into_response())
}

fn selection(page: &str) -> laravel::Result<(&str, &str)> {
    if let Some((kind, locale)) = page.split_once('-')
        && ["faq", "terms"].contains(&kind)
        && lang::LOCALES.contains(&locale)
    {
        return Ok((kind, locale));
    }
    laravel::abort!(404);
}

fn render(
    settings: &Settings,
    kind: &str,
    locale: &str,
    raw: Option<&str>,
    error: Option<&str>,
) -> laravel::Result<Response> {
    let content = if kind == "faq" {
        match raw
            .filter(|raw| raw.len() <= site_pages::CONTENT_LIMIT)
            .and_then(|raw| serde_json::from_str::<Vec<site_pages::Question>>(raw).ok())
        {
            Some(rows) if !rows.is_empty() && rows.len() <= 20 => serde_json::to_string(&rows)?,
            _ => serde_json::to_string(&site_pages::questions(settings, locale))?,
        }
    } else {
        match raw.filter(|raw| raw.len() <= site_pages::CONTENT_LIMIT) {
            Some(raw) => crate::services::content::sanitize_html(raw),
            None => site_pages::terms(settings, locale),
        }
    };
    let mut response = view(
        "admin.public_pages",
        data! {
            kind, editor_locale => locale, content, error,
            faq_visible => settings.bool(site_pages::FAQ_VISIBLE),
        },
    )
    .into_response();
    if error.is_some() {
        *response.status_mut() = laravel::http::StatusCode::UNPROCESSABLE_ENTITY;
    }
    Ok(response)
}
