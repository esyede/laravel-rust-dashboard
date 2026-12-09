//! `/news`: published articles for members.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::models::User;
use crate::services::content;
use crate::support::paging;

const PER_PAGE: u64 = 10;
const OTHERS: usize = 5;

pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let mut page = content::published_query().paginate(PER_PAGE).await?;
    let last = page.last_page().max(1);
    if page.current_page() > last {
        page = content::published_query().paginate(PER_PAGE).page(last).await?;
    }
    let pager = paging::pager(&page);
    let items = content::cards(&user, page.items(), 220).await?;
    Ok(view("news.index", data! { items, pager }).into_response())
}

pub async fn show(Authenticated(user): Authenticated<User>, Params(id): Params<u64>) -> laravel::Result<Response> {
    let Some(mut row) = content::find_published(id).await? else {
        laravel::abort!(404);
    };
    content::record_read(&mut row, &user).await?;
    let (older, newer) = content::neighbors(&row).await?;
    let older = card(&user, older).await?;
    let newer = card(&user, newer).await?;
    let others: Vec<_> = content::cards(&user, &content::published(OTHERS as u64 + 1, 0).await?, 0)
        .await?
        .into_iter()
        .filter(|card| card["id"].as_u64() != Some(row.id))
        .take(OTHERS)
        .collect();
    let article = json!({
        "id": row.id, "title": row.title, "published_at": row.published_at, "views": row.views,
        "body": content::body_html(&row.body, &row.format),
        "minutes": content::reading_minutes(&content::plain_text(&row.body, &row.format)),
    });
    Ok(view("news.show", data! { article, older, newer, others }).into_response())
}

async fn card(user: &User, row: Option<crate::models::News>) -> laravel::Result<Option<serde_json::Value>> {
    Ok(match row {
        Some(row) => content::cards(user, &[row], 0).await?.pop(),
        None => None,
    })
}
