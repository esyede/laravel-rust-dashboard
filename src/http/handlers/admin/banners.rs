//! `/admin/banners`: the member dashboard carousel.

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::http::UploadedFile;
use laravel::prelude::*;
use laravel::validation::ValidRequest;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{Admin, Banner};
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
        .filter(|status| matches!(status.as_str(), "active" | "hidden"));
    let q = filters.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let page = Banner::query()
        .filter(
            filters
                .status
                .as_deref()
                .map(|status| Banner::is_active.eq(status == "active")),
        )
        .filter(q.map(|q| Banner::title.contains(q)))
        .order_by(Banner::sort_order)
        .order_by(Banner::id)
        .paginate(paging::per_page(filters.per_page))
        .await?
        .appends(&filters);
    let pager = paging::pager(&page);
    let rows: Vec<Value> = page
        .items()
        .iter()
        .map(|row| json!({ "id": row.id, "title": row.title, "link": row.link_url, "sort_order": row.sort_order, "active": row.is_active, "image": admin_image_url(row) }))
        .collect();
    let active = filters.status.is_some() || q.is_some();
    Ok(view(
        "admin.banners.index",
        data! { rows, pager, filters, active, per_page => paging::per_page(filters.per_page) },
    )
    .into_response())
}

fn admin_image_url(row: &Banner) -> String {
    format!("/admin/banners/{}/image?v={}", row.id, content::image_version(row))
}

pub async fn create(Authenticated(_admin): Authenticated<Admin>, request: Request) -> laravel::Result<Response> {
    let form = json!({ "id": 0, "title": "", "link_url": "", "sort_order": "0", "active": true, "image": "" });
    Ok(render(
        &request,
        form,
        HashMap::new(),
        200,
        content::image_max_mb("banners").await?,
    ))
}

pub async fn edit(
    Authenticated(_admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    request: Request,
) -> laravel::Result<Response> {
    let row = find(id).await?;
    let form = json!({
        "id": row.id, "title": row.title, "link_url": row.link_url.clone().unwrap_or_default(),
        "sort_order": row.sort_order.to_string(), "active": row.is_active, "image": admin_image_url(&row),
    });
    Ok(render(
        &request,
        form,
        HashMap::new(),
        200,
        content::image_max_mb("banners").await?,
    ))
}

#[laravel::input]
#[validate(authenticated)]
pub struct BannerForm {
    title: Option<String>,
    link_url: Option<String>,
    sort_order: Option<String>,
    is_active: Option<String>,
    image: Option<UploadedFile>,
}

pub async fn store(
    Authenticated(admin): Authenticated<Admin>,
    input: ValidRequest<BannerForm>,
) -> laravel::Result<Response> {
    let (form, request) = input.into_parts();
    let (input, echo) = read(form).await?;
    let max_mb = content::image_max_mb("banners").await?;
    let mut errors = parse_errors(&echo);
    if errors.is_empty() {
        errors = content::validate_banner(&input, true, max_mb);
    }
    if !errors.is_empty() {
        return Ok(invalid(&request, None, echo, errors, max_mb));
    }
    // Keep the locked upload future off the request stack.
    let row = Box::pin(content::create_banner(input)).await?;
    log(&request, &admin, "admin.banner_created", &row).await;
    request.session()?.flash("flash.success", "banners.admin.created");
    Ok(htmx::location(&request, "/admin/banners"))
}

pub async fn update(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    input: ValidRequest<BannerForm>,
) -> laravel::Result<Response> {
    let row = find(id).await?;
    let (form, request) = input.into_parts();
    let (input, echo) = read(form).await?;
    let max_mb = content::image_max_mb("banners").await?;
    let mut errors = parse_errors(&echo);
    if errors.is_empty() {
        errors = content::validate_banner(&input, false, max_mb);
    }
    if !errors.is_empty() {
        return Ok(invalid(&request, Some(&row), echo, errors, max_mb));
    }
    if !content::update_banner(&row, input).await? {
        request.session()?.flash("flash.error", "banners.admin.changed");
        return Ok(htmx::location(&request, "/admin/banners"));
    }
    log(&request, &admin, "admin.banner_updated", &row).await;
    request.session()?.flash("flash.success", "banners.admin.updated");
    Ok(htmx::location(&request, "/admin/banners"))
}

pub async fn destroy(
    Authenticated(admin): Authenticated<Admin>,
    Params(id): Params<u64>,
    request: Request,
) -> laravel::Result<Response> {
    let row = find(id).await?;
    content::delete_banner(&row).await?;
    log(&request, &admin, "admin.banner_deleted", &row).await;
    request.session()?.flash("flash.success", "banners.admin.deleted");
    Ok(htmx::location(&request, "/admin/banners"))
}

/// The form as typed, echoed back on a 422.
struct Echo {
    title: String,
    link_url: String,
    sort_order: String,
    active: bool,
}

async fn read(form: BannerForm) -> laravel::Result<(content::BannerInput, Echo)> {
    let image = match form.image {
        Some(file) => Some(file.bytes().await?.to_vec()).filter(|bytes| !bytes.is_empty()),
        None => None,
    };
    let echo = Echo {
        title: form.title.unwrap_or_default(),
        link_url: form.link_url.unwrap_or_default(),
        sort_order: form.sort_order.unwrap_or_default(),
        active: form.is_active.as_deref() == Some("true"),
    };
    let input = content::BannerInput {
        title: echo.title.clone(),
        link_url: echo.link_url.clone(),
        sort_order: echo.sort_order.trim().parse().unwrap_or(0),
        active: echo.active,
        image,
    };
    Ok((input, echo))
}

fn parse_errors(echo: &Echo) -> content::Errors {
    let raw = echo.sort_order.trim();
    let mut errors = content::Errors::new();
    if !raw.is_empty() && raw.parse::<i64>().is_err() {
        errors.insert("sort_order", "banners.errors.sort_order");
    }
    errors
}

fn invalid(request: &Request, row: Option<&Banner>, echo: Echo, errors: content::Errors, max_mb: i64) -> Response {
    let form = json!({
        "id": row.map_or(0, |row| row.id), "title": echo.title, "link_url": echo.link_url,
        "sort_order": echo.sort_order, "active": echo.active, "image": row.map(admin_image_url).unwrap_or_default(),
    });
    render(request, form, errors, 422, max_mb)
}

/// The form alone for the modal (htmx), or on a page of its own.
fn render(request: &Request, form: Value, errors: content::Errors, status: u16, max_mb: i64) -> Response {
    let template = if htmx::is_htmx(request) {
        "admin.banners.form"
    } else {
        "admin.banners.edit"
    };
    let mut response = view(template, data! { form, errors, max_mb }).into_response();
    *response.status_mut() = laravel::http::StatusCode::from_u16(status).unwrap_or_default();
    response
}

async fn find(id: u64) -> laravel::Result<Banner> {
    match Banner::find(id).await? {
        Some(row) => Ok(row),
        None => laravel::abort!(404),
    }
}

async fn log(request: &Request, admin: &Admin, action: &str, row: &Banner) {
    let entry = activity::Entry {
        action,
        subject_type: "banner",
        subject_id: row.id,
        team_id: None,
        properties: Some(json!({ "title": row.title })),
    };
    activity::log_admin(request, admin.id, entry).await;
}
