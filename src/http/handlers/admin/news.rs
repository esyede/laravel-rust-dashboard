//! `/admin/news`: articles for members, written in a rich-text editor and
//! published now, later or kept as drafts (PRD M19).

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::validation::ValidRequest;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{Admin, News};
use crate::services::{activity, content};
use crate::support::{htmx, paging};

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    #[validate(max_length(255))]
    q: Option<String>,
    status: Option<String>,
    per_page: Option<u64>,
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(mut filters): Query<Filters>,
) -> laravel::Result<Response> {
    filters.status = filters
        .status
        .filter(|status| [content::DRAFT, content::SCHEDULED, content::PUBLISHED].contains(&status.as_str()));
    let now = Timestamp::from_second(laravel::now().timestamp().as_second())?;
    let status = filters.status.as_deref().map(|status| match status {
        content::DRAFT => News::published_at.is_null(),
        content::SCHEDULED => News::published_at.gt(now),
        _ => News::published_at.le(now),
    });
    let q = filters.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let page = News::query()
        .filter(status)
        .filter(q.map(|q| News::title.contains(q)))
        .order_by(News::id.desc())
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&page);
    let rows: Vec<Value> = page
        .items()
        .iter()
        .map(|row| json!({ "id": row.id, "title": row.title, "status": content::status(row), "published_at": row.published_at, "views": row.views }))
        .collect();
    let active = filters.status.is_some() || q.is_some();
    Ok(view(
        "admin.news.index",
        data! { rows, pager, filters, active, per_page => paging::per_page(filters.per_page) },
    )
    .into_response())
}

pub async fn create(Authenticated(_admin): Authenticated<Admin>) -> laravel::Result<Response> {
    let form = json!({ "id": 0, "title": "", "body": "", "publish": true, "published_at": "" });
    page(form, HashMap::new(), 200).await
}

pub async fn edit(Authenticated(_admin): Authenticated<Admin>, Params(id): Params<u64>) -> laravel::Result<Response> {
    let row = find(id).await?;
    let zone = content::display_zone().await?;
    let form = json!({
        "id": row.id, "title": row.title, "body": content::body_html(&row.body, &row.format),
        "publish": row.published_at.is_some(), "published_at": content::format_time(row.published_at, &zone),
    });
    page(form, HashMap::new(), 200).await
}

#[laravel::input]
#[validate(authenticated)]
pub struct NewsForm {
    title: Option<String>,
    body: Option<String>,
    status: Option<String>,
    published_at: Option<String>,
}

impl NewsForm {
    fn input(self) -> content::NewsInput {
        content::NewsInput {
            title: self.title.unwrap_or_default(),
            body: self.body.unwrap_or_default(),
            format: content::FORMAT_HTML,
            publish: self.status.as_deref() == Some(content::PUBLISHED),
            published_at: self.published_at.unwrap_or_default(),
        }
    }
}

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<NewsForm>,
) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    let input = form.input();
    let zone = content::display_zone().await?;
    let errors = content::validate_news(&input, &zone);
    if !errors.is_empty() {
        return invalid(&request, None, &input, errors).await;
    }
    let row = content::create_news(&admin, &input, &zone).await?;
    log(&request, &admin, "admin.news_created", &row).await;
    request.session()?.flash("flash.success", "news.admin.created");
    Ok(htmx::location(&request, "/admin/news"))
}

pub async fn update(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    input: ValidRequest<NewsForm>,
) -> laravel::Result<Response> {
    let row = find(id).await?;
    let (form, request) = input.into_parts();
    let input = form.input();
    let zone = content::display_zone().await?;
    let errors = content::validate_news(&input, &zone);
    if !errors.is_empty() {
        return invalid(&request, Some(&row), &input, errors).await;
    }
    content::update_news(&row, &input, &zone).await?;
    log(&request, &admin, "admin.news_updated", &row).await;
    request.session()?.flash("flash.success", "news.admin.updated");
    Ok(htmx::location(&request, "/admin/news"))
}

pub async fn destroy(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    request: Request,
) -> laravel::Result<Response> {
    let row = find(id).await?;
    content::delete_news(&row).await?;
    log(&request, &admin, "admin.news_deleted", &row).await;
    request.session()?.flash("flash.success", "news.admin.deleted");
    Ok(htmx::location(&request, "/admin/news"))
}

async fn invalid(
    request: &Request,
    row: Option<&News>,
    input: &content::NewsInput,
    errors: content::Errors,
) -> laravel::Result<Response> {
    let form = json!({
        "id": row.map_or(0, |row| row.id), "title": input.title, "body": content::sanitize_html(&input.body),
        "publish": input.publish, "published_at": input.published_at,
    });
    if htmx::is_htmx(request) {
        let zone = content::zone_label(&content::display_zone().await?);
        let mut response = view("admin.news.form", data! { form, errors, zone }).into_response();
        *response.status_mut() = laravel::http::StatusCode::UNPROCESSABLE_ENTITY;
        return Ok(response);
    }
    page(form, errors, 422).await
}

async fn page(form: Value, errors: content::Errors, status: u16) -> laravel::Result<Response> {
    let zone = content::zone_label(&content::display_zone().await?);
    let mut response = view("admin.news.edit", data! { form, errors, zone }).into_response();
    *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
    Ok(response)
}

async fn find(id: u64) -> laravel::Result<News> {
    match News::find(id).await? {
        Some(row) => Ok(row),
        None => laravel::abort!(404),
    }
}

async fn log(request: &Request, admin: &Admin, action: &str, row: &News) {
    let entry = activity::Entry {
        action,
        subject_type: "news",
        subject_id: row.id,
        team_id: None,
        properties: Some(json!({ "title": row.title })),
    };
    activity::log_admin(request, admin.id, entry).await;
}
