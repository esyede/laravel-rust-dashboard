//! Banners (dashboard carousel slides) and news articles. Their images
//! are not secret, so they are stored as-is under a random name; a new
//! image gets a new name, which keeps image URLs safe to cache forever.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use laravel::cache;
use laravel::db::{self, col, values};
use laravel::model::create;
use laravel::prelude::*;
use laravel::storage;
use laravel::stream::TryStreamExt;
use laravel::time::Timestamp;
use laravel::time::civil::DateTime;
use regex::Regex;
use serde_json::json;

use crate::config::site::Site;
use crate::models::{Admin, Banner, News, NewsRead, User};
use crate::services::settings::{self, Settings};
use crate::support::images::{self, Problem};
use crate::support::sql::write_once;
use crate::support::{lang, resubmit, shared, timezones};

pub const BANNER_FOLDER: &str = "banners";
pub const NEWS_IMAGE_FOLDER: &str = "news-images";
pub const NEWS_IMAGE_PATH: &str = "/media/news/";

pub const DRAFT: &str = "draft";
pub const SCHEDULED: &str = "scheduled";
pub const PUBLISHED: &str = "published";
pub const FORMAT_TEXT: &str = "text";
pub const FORMAT_HTML: &str = "html";
const TITLE_MAX: usize = 200;
const BODY_MAX: usize = 20_000;
const NEWS_TIME_LAYOUT: &str = "%Y-%m-%dT%H:%M";

pub type Errors = HashMap<&'static str, &'static str>;

// ---------------------------------------------------------------- banners

/// The admin banner form; `image` `None` keeps the current image (edit).
pub struct BannerInput {
    pub title: String,
    pub link_url: String,
    pub sort_order: i64,
    pub active: bool,
    pub image: Option<Vec<u8>>,
}

/// Checks the banner form; `max_mb` is the banners feature's image limit.
pub fn validate_banner(input: &BannerInput, require_image: bool, max_mb: i64) -> Errors {
    let mut errors = Errors::new();
    let title = input.title.trim();
    if title.is_empty() {
        errors.insert("title", "banners.errors.title_required");
    } else if title.chars().count() > 150 {
        errors.insert("title", "banners.errors.title_too_long");
    }
    let link = input.link_url.trim();
    if !link.is_empty() && !valid_banner_link(link) {
        errors.insert("link_url", "banners.errors.link_invalid");
    }
    if !(0..=9999).contains(&input.sort_order) {
        errors.insert("sort_order", "banners.errors.sort_order");
    }
    if (input.image.is_some() || require_image)
        && let Err(problem) = sniff_banner(input.image.as_deref().unwrap_or_default(), max_mb)
    {
        errors.insert("image", problem);
    }
    errors
}

/// An absolute http(s) URL or a path inside the app ("/news/3"); never
/// "//host", a javascript: URL, or whitespace and backslashes (browsers drop
/// tabs and read "\" as "/", which would turn "/\t/evil" into "//evil").
pub fn valid_banner_link(link: &str) -> bool {
    if link.len() > 500 || link.chars().any(|c| c <= ' ' || c == '\\' || c == '\x7f') {
        return false;
    }
    if let Some(rest) = link.strip_prefix('/') {
        return !rest.starts_with('/');
    }
    let Some((scheme, rest)) = link.split_once("://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") && !host.is_empty()
}

/// The largest image the feature `key` (`banners` or `news`) takes, in MB.
pub async fn image_max_mb(key: &str) -> laravel::Result<i64> {
    Ok(Settings::load().await?.int(&format!("{key}.image_max_mb")).max(1))
}

fn sniff_banner(data: &[u8], max_mb: i64) -> Result<&'static str, &'static str> {
    images::sniff(data, (max_mb as usize) << 20).map_err(|problem| match problem {
        Problem::Missing => "banners.errors.image_required",
        Problem::TooLarge => "banners.errors.image_too_large",
        Problem::BadType => "banners.errors.image_type",
    })
}

/// The first `limit` slides members see, in display order.
async fn active_banners(limit: u64) -> laravel::Result<Vec<Banner>> {
    Banner::query()
        .filter(Banner::is_active.eq(true))
        .order_by(Banner::sort_order)
        .order_by(Banner::id)
        .limit(limit)
        .get()
        .await
}

/// The dashboard carousel: `banners.dashboard_count` active slides.
pub async fn banner_slides() -> laravel::Result<Vec<serde_json::Value>> {
    Ok(dashboard_content().await?.banners)
}

/// What every member's dashboard shows alike.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct DashboardContent {
    banners: Vec<serde_json::Value>,
    news: Vec<serde_json::Value>,
}

/// Reads the content through the cache store. It is kept under the settings
/// version, which every content write bumps too, for as long as the settings
/// are, and never past the moment the next article goes live.
#[laravel::once]
async fn dashboard_content() -> laravel::Result<DashboardContent> {
    let ttl = laravel::config().section::<Site>().settings_cache_ttl as i64;
    if ttl == 0 {
        return read_dashboard_content().await;
    }
    let key = match settings::version().await {
        Ok(version) => format!("content.dashboard.{version}"),
        Err(error) => {
            tracing::error!(%error, "content cache unavailable; reading the tables");
            return read_dashboard_content().await;
        }
    };
    if let Ok(Some(content)) = cache::get::<DashboardContent>(&key).await {
        return Ok(content);
    }
    // Kept for the request before the turn, so loading takes one turn only.
    Settings::load().await?;
    let _turn = shared::turn(&key).await;
    if let Ok(Some(content)) = cache::get::<DashboardContent>(&key).await {
        return Ok(content);
    }
    let content = read_dashboard_content().await?;
    let next = News::query()
        .filter(News::published_at.gt(now_second()))
        .order_by(News::published_at)
        .first()
        .await?
        .and_then(|row| row.published_at);
    let ttl = next.map_or(ttl, |at| {
        ttl.min(at.as_second() - laravel::now().timestamp().as_second())
    });
    if ttl > 0
        && let Err(error) = cache::put(&key, &content, ttl.seconds()).await
    {
        tracing::warn!(%error, "content cache: not stored");
    }
    Ok(content)
}

async fn read_dashboard_content() -> laravel::Result<DashboardContent> {
    let limit = Settings::load().await?.int("news.dashboard_count").max(1) as u64;
    let news = published(limit, 0).await?;
    Ok(DashboardContent {
        banners: read_banner_slides().await?,
        news: news.iter().map(|row| card(row, 90)).collect(),
    })
}

async fn read_banner_slides() -> laravel::Result<Vec<serde_json::Value>> {
    let limit = Settings::load().await?.int("banners.dashboard_count").max(0) as u64;
    Ok(active_banners(limit)
        .await?
        .into_iter()
        .map(|row| {
            let link = row.link_url.clone().unwrap_or_default();
            json!({
                "id": row.id, "title": row.title,
                "image": format!("/banners/{}/image?v={}", row.id, image_version(&row)),
                "external": link.starts_with("http://") || link.starts_with("https://"),
                "link": link,
            })
        })
        .collect())
}

pub fn image_version(row: &Banner) -> &str {
    row.image_file.trim_end_matches(".img")
}

/// Stores a new banner; the input must have passed `validate_banner`. The
/// same title again within the resubmit window returns the banner made.
pub async fn create_banner(input: BannerInput) -> laravel::Result<Banner> {
    // Banners have no author row to lock: creates take turns on a lock.
    laravel::cache::lock("banners:create", 30.seconds())?
        .block(10.seconds())
        .get(async || {
            let title = input.title.trim();
            let recent = Banner::query()
                .filter(Banner::title.eq(title) & Banner::created_at.gt(resubmit::cutoff()))
                .order_by(Banner::id.desc())
                .first()
                .await?;
            match recent {
                Some(banner) => Ok(banner),
                None => store_banner(input).await,
            }
        })
        .await
}

async fn store_banner(input: BannerInput) -> laravel::Result<Banner> {
    let data = input.image.unwrap_or_default();
    let mime = sniff_banner(&data, image_max_mb("banners").await?).map_err(laravel::Error::msg)?;
    let name = store(BANNER_FOLDER, &images::random_name("img"), data).await?;
    let link = Some(input.link_url.trim().to_string()).filter(|link| !link.is_empty());
    let created = write_once(create!(Banner {
        title: input.title.trim(),
        link_url: link,
        image_file: &name,
        image_mime: mime,
        sort_order: input.sort_order as i32,
        is_active: input.active
    }))
    .await;
    if created.is_err() {
        remove(BANNER_FOLDER, &name).await;
    }
    settings::forget_cache().await;
    created
}

/// Saves the form; a new image replaces (and deletes) the old one. False
/// when the banner was deleted, or its image replaced, since `row` was
/// read: nothing is saved then.
pub async fn update_banner(row: &Banner, input: BannerInput) -> laravel::Result<bool> {
    let mut image = None;
    if let Some(data) = input.image {
        let mime = sniff_banner(&data, image_max_mb("banners").await?).map_err(laravel::Error::msg)?;
        image = Some((store(BANNER_FOLDER, &images::random_name("img"), data).await?, mime));
    }
    let link = Some(input.link_url.trim().to_string()).filter(|link| !link.is_empty());
    let mut values = values! {
        title: input.title.trim(),
        link_url: link,
        sort_order: input.sort_order,
        is_active: input.active,
        updated_at: laravel::now().timestamp(),
    };
    // Only a new image is written, and only over the one this form showed:
    // a save from a stale form must not point the row at a deleted file.
    if let Some((name, mime)) = &image {
        values = values.set("image_file", name.as_str()).set("image_mime", *mime);
    }
    let saved = write_once(
        db::table("banners")
            .filter(col("id").eq(row.id) & col("image_file").eq(row.image_file.as_str()))
            .update(values),
    )
    .await;
    settings::forget_cache().await;
    match (saved, image) {
        (Ok(1), Some(_)) => remove(BANNER_FOLDER, &row.image_file).await,
        (Ok(1), None) => {}
        (Ok(_), image) => {
            if let Some((name, _)) = image {
                remove(BANNER_FOLDER, &name).await;
            }
            return Ok(false);
        }
        (Err(error), image) => {
            if let Some((name, _)) = image {
                remove(BANNER_FOLDER, &name).await;
            }
            return Err(error);
        }
    }
    Ok(true)
}

/// Deletes the banner and the image it holds now (not the one `row` read).
pub async fn delete_banner(row: &Banner) -> laravel::Result<()> {
    let id = row.id;
    let image = db::transaction(async |_| {
        let current = db::table("banners")
            .filter(col("id").eq(id))
            .lock_for_update()
            .value::<String>("image_file")
            .await?;
        db::table("banners").filter(col("id").eq(id)).delete().await?;
        Ok(current)
    })
    .await?;
    settings::forget_cache().await;
    if let Some(image) = image {
        remove(BANNER_FOLDER, &image).await;
    }
    Ok(())
}

pub async fn banner_image(row: &Banner) -> laravel::Result<Vec<u8>> {
    Ok(storage::get(&format!("{BANNER_FOLDER}/{}", row.image_file))
        .await?
        .to_vec())
}

// ------------------------------------------------------------------- news

/// The admin news form. The editor always posts HTML.
pub struct NewsInput {
    pub title: String,
    pub body: String,
    pub format: &'static str,
    pub publish: bool,
    pub published_at: String,
}

/// draft (no publication time), scheduled (in the future) or published.
pub fn status(row: &News) -> &'static str {
    match row.published_at {
        None => DRAFT,
        Some(at) if at > laravel::now().timestamp() => SCHEDULED,
        Some(_) => PUBLISHED,
    }
}

pub fn validate_news(input: &NewsInput, zone: &str) -> Errors {
    let mut errors = Errors::new();
    let title = input.title.trim();
    if title.is_empty() {
        errors.insert("title", "news.errors.title_required");
    } else if title.chars().count() > TITLE_MAX {
        errors.insert("title", "news.errors.title_too_long");
    }
    let plain = plain_text(&input.body, input.format);
    let plain = plain.trim();
    if plain.is_empty() && !HAS_IMAGE.is_match(&input.body) {
        errors.insert("body", "news.errors.body_required");
    } else if plain.chars().count() > BODY_MAX || input.body.len() > 5 * BODY_MAX {
        errors.insert("body", "news.errors.body_too_long");
    }
    if input.publish && !input.published_at.trim().is_empty() && parse_time(&input.published_at, zone).is_none() {
        errors.insert("published_at", "news.errors.published_at");
    }
    errors
}

/// A datetime-local value in the display zone.
pub fn parse_time(value: &str, zone: &str) -> Option<Timestamp> {
    let local = DateTime::strptime(NEWS_TIME_LAYOUT, value.trim()).ok()?;
    local.in_tz(zone).ok().map(|at| at.timestamp())
}

pub fn format_time(at: Option<Timestamp>, zone: &str) -> String {
    at.and_then(|at| at.in_tz(zone).ok())
        .map(|at| at.strftime(NEWS_TIME_LAYOUT).to_string())
        .unwrap_or_default()
}

fn now_second() -> Timestamp {
    Timestamp::from_second(laravel::now().timestamp().as_second()).unwrap_or_default()
}

/// The fields `create_news` and `update_news` write.
fn fill(
    input: &NewsInput,
    current: Option<Timestamp>,
    zone: &str,
) -> (String, String, &'static str, Option<Timestamp>) {
    let (body, format) = if input.format == FORMAT_HTML {
        (sanitize_html(&input.body), FORMAT_HTML)
    } else {
        (input.body.replace("\r\n", "\n").trim().to_string(), FORMAT_TEXT)
    };
    let published_at = if !input.publish {
        None
    } else {
        parse_time(&input.published_at, zone)
            .or(current)
            .or_else(|| Some(now_second()))
    };
    (input.title.trim().to_string(), body, format, published_at)
}

/// The same title by the same admin again within the resubmit window
/// returns the article made, so members are not notified twice.
pub async fn create_news(admin: &Admin, input: &NewsInput, zone: &str) -> laravel::Result<News> {
    let (title, body, format, published_at) = fill(input, None, zone);
    let news = db::transaction(async |_| {
        db::table("admins")
            .filter(col("id").eq(admin.id))
            .lock_for_update()
            .value::<u64>("id")
            .await?;
        let recent = News::query()
            .filter(News::created_by.eq(admin.id) & News::title.eq(&title))
            .filter(News::created_at.gt(resubmit::cutoff()))
            .order_by(News::id.desc())
            .first()
            .await?;
        if let Some(news) = recent {
            return Ok(news);
        }
        create!(News {
            title: &title,
            body: body,
            format: format,
            published_at: published_at,
            created_by: Some(admin.id)
        })
        .await
    })
    .await?;
    settings::forget_cache().await;
    Ok(news)
}

pub async fn update_news(row: &News, input: &NewsInput, zone: &str) -> laravel::Result<()> {
    let (title, body, format, published_at) = fill(input, row.published_at, zone);
    db::table("news")
        .filter(col("id").eq(row.id))
        .update(values! {
            title: title,
            body: body,
            format: format,
            published_at: published_at,
            updated_at: laravel::now().timestamp(),
        })
        .await?;
    settings::forget_cache().await;
    Ok(())
}

pub async fn delete_news(row: &News) -> laravel::Result<()> {
    db::table("news_reads")
        .filter(col("news_id").eq(row.id))
        .delete()
        .await?;
    db::table("news").filter(col("id").eq(row.id)).delete().await?;
    settings::forget_cache().await;
    Ok(())
}

/// Published articles, newest first.
pub fn published_query() -> laravel::db::Builder<News> {
    News::query()
        .filter(News::published_at.le(now_second()))
        .order_by(News::published_at.desc())
        .order_by(News::id.desc())
}

pub async fn published(limit: u64, offset: u64) -> laravel::Result<Vec<News>> {
    published_query().limit(limit).offset(offset).get().await
}

pub async fn published_count() -> laravel::Result<u64> {
    News::query().filter(News::published_at.le(now_second())).count().await
}

pub async fn find_published(id: u64) -> laravel::Result<Option<News>> {
    Ok(News::find(id).await?.filter(|row| status(row) == PUBLISHED))
}

/// Counts the member's first read of the article; true when it was new.
pub async fn record_read(row: &mut News, user: &User) -> laravel::Result<bool> {
    let seen = NewsRead::query()
        .filter(NewsRead::news_id.eq(row.id) & NewsRead::user_id.eq(user.id))
        .exists()
        .await?;
    if seen
        || create!(NewsRead {
            news_id: row.id,
            user_id: user.id
        })
        .await
        .is_err()
    {
        return Ok(false);
    }
    write_once(db::table("news").filter(col("id").eq(row.id)).increment("views", 1)).await?;
    row.views += 1;
    Ok(true)
}

/// The ids among `ids` the member has opened.
pub async fn read_ids(user: &User, ids: &[u64]) -> laravel::Result<HashSet<u64>> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    Ok(NewsRead::query()
        .filter(NewsRead::user_id.eq(user.id) & NewsRead::news_id.is_in(ids))
        .get()
        .await?
        .into_iter()
        .map(|read| read.news_id)
        .collect())
}

/// The published articles just before and after this one.
pub async fn neighbors(row: &News) -> laravel::Result<(Option<News>, Option<News>)> {
    let Some(at) = row.published_at else {
        return Ok((None, None));
    };
    let older = News::query()
        .filter(News::published_at.lt(at) | (News::published_at.eq(at) & News::id.lt(row.id)))
        .order_by(News::published_at.desc())
        .order_by(News::id.desc())
        .first()
        .await?;
    let newer = News::query()
        .filter(News::published_at.gt(at) | (News::published_at.eq(at) & News::id.gt(row.id)))
        .filter(News::published_at.le(now_second()))
        .order_by(News::published_at)
        .order_by(News::id)
        .first()
        .await?;
    Ok((older, newer))
}

/// List cards: title, excerpt (`excerpt` characters, 0 = none), date,
/// readers and whether the member has opened it.
pub async fn cards(user: &User, rows: &[News], excerpt: usize) -> laravel::Result<Vec<serde_json::Value>> {
    mark_read(user, rows.iter().map(|row| card(row, excerpt)).collect()).await
}

fn card(row: &News, excerpt: usize) -> serde_json::Value {
    json!({
        "id": row.id, "title": row.title,
        "excerpt": excerpt_of(&plain_text(&row.body, &row.format), excerpt),
        "published_at": row.published_at, "views": row.views,
    })
}

async fn mark_read(user: &User, mut cards: Vec<serde_json::Value>) -> laravel::Result<Vec<serde_json::Value>> {
    let ids: Vec<u64> = cards.iter().filter_map(|card| card["id"].as_u64()).collect();
    let read = read_ids(user, &ids).await?;
    for card in &mut cards {
        card["read"] = card["id"].as_u64().is_some_and(|id| read.contains(&id)).into();
    }
    Ok(cards)
}

/// The dashboard's latest news (`news.dashboard_count` articles).
pub async fn latest_cards(user: &User) -> laravel::Result<Vec<serde_json::Value>> {
    mark_read(user, dashboard_content().await?.news).await
}

pub fn reading_minutes(text: &str) -> i64 {
    ((text.split_whitespace().count() as i64 + 199) / 200).max(1)
}

/// The first `limit` characters cut at a word, with an ellipsis.
pub fn excerpt_of(body: &str, limit: usize) -> String {
    let text = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= limit {
        return text;
    }
    let mut cut: String = text.chars().take(limit).collect();
    if let Some(space) = cut.rfind(' ')
        && cut[..space].chars().count() > limit / 2
    {
        cut.truncate(space);
    }
    // Never end inside an emoji sequence (joiner, variation selector, skin tone).
    let emoji_part = |c: char| c == '\u{200d}' || c == '\u{fe0f}' || ('\u{1f3fb}'..='\u{1f3ff}').contains(&c);
    loop {
        let chars: Vec<char> = cut.chars().collect();
        let n = chars.len();
        if n == 0 || !(emoji_part(chars[n - 1]) || (n >= 2 && chars[n - 2] == '\u{200d}')) {
            break;
        }
        cut = chars[..n - 1].iter().collect();
    }
    format!("{}…", cut.trim_end_matches([' ', ',', '.', ';', ':']))
}

// --------------------------------------------------------------- news html

static HAS_IMAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<img\s").unwrap());
static BLOCK_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)</(p|h[1-6]|li|div|blockquote)>|<br\s*/?>|<hr\s*/?>").unwrap());
static ANY_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").unwrap());
static IMAGE_SRC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/media/news/[a-f0-9]{32}\.(png|jpg|webp)$").unwrap());
static IMAGE_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-f0-9]{32}\.(png|jpg|webp)$").unwrap());
static IMAGE_REF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"{}([a-f0-9]{{32}}\.(?:png|jpg|webp))",
        regex::escape(NEWS_IMAGE_PATH)
    ))
    .unwrap()
});

/// The editor images an article body shows.
pub fn news_image_names(body: &str) -> impl Iterator<Item = &str> {
    IMAGE_REF
        .captures_iter(body)
        .filter_map(|capture| capture.get(1).map(|name| name.as_str()))
}

/// Deletes editor images no article shows and untouched for `min_age`: an
/// image uploaded into a form not saved yet, or taken out of (or gone
/// with) an article. Files are listed before the articles are read, so an
/// image saved into an article meanwhile is seen as shown.
pub async fn prune_news_images(min_age: std::time::Duration) -> laravel::Result<u64> {
    let found: Vec<String> = storage::files(NEWS_IMAGE_FOLDER)?.try_collect().await?;
    let cutoff = std::time::SystemTime::now() - min_age;
    let mut stale = Vec::new();
    for key in found {
        let name = key.rsplit('/').next().unwrap_or_default().to_string();
        if !IMAGE_NAME.is_match(&name) {
            continue;
        }
        if storage::last_modified(&key).await?.is_some_and(|at| at <= cutoff) {
            stale.push((key, name));
        }
    }
    if stale.is_empty() {
        return Ok(0);
    }
    let mut shown = HashSet::new();
    for row in News::query().filter(News::format.eq(FORMAT_HTML)).get().await? {
        shown.extend(news_image_names(&row.body).map(str::to_string));
    }
    let mut deleted = 0;
    for (key, name) in stale {
        if !shown.contains(&name) {
            storage::delete(&key).await?;
            deleted += 1;
        }
    }
    Ok(deleted)
}
static ABSOLUTE_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<a href="(https?://[^"]*)" rel="nofollow">"#).unwrap());

static POLICY: LazyLock<ammonia::Builder<'static>> = LazyLock::new(|| {
    const ALIGNED: [&str; 6] = ["p", "h2", "h3", "h4", "li", "div"];
    let mut policy = ammonia::Builder::empty();
    policy
        .add_tags([
            "p",
            "br",
            "h2",
            "h3",
            "h4",
            "strong",
            "b",
            "em",
            "i",
            "u",
            "s",
            "strike",
            "del",
            "ul",
            "ol",
            "li",
            "blockquote",
            "hr",
            "div",
            "span",
            "a",
            "img",
        ])
        .add_tag_attributes("a", ["href"])
        .add_tag_attributes("img", ["src", "alt"])
        .url_schemes(HashSet::from(["http", "https", "mailto"]))
        .link_rel(Some("nofollow"))
        .attribute_filter(|element, attribute, value| match attribute {
            "style" => value.split(';').find_map(|declaration| {
                let (property, align) = declaration.split_once(':')?;
                let align = align.trim().to_ascii_lowercase();
                (property.trim().eq_ignore_ascii_case("text-align")
                    && ["left", "center", "right", "justify"].contains(&align.as_str()))
                .then(|| Cow::Owned(format!("text-align: {align}")))
            }),
            "src" if element == "img" => IMAGE_SRC.is_match(value).then_some(Cow::Borrowed(value)),
            _ => Some(Cow::Borrowed(value)),
        });
    for tag in ALIGNED.into_iter().chain(["blockquote"]) {
        policy.add_tag_attributes(tag, ["style"]);
    }
    policy
});

/// Keeps the editor's formatting, links (nofollow; outside links open in a
/// new tab) and uploaded images, and drops everything else.
pub fn sanitize_html(raw: &str) -> String {
    let clean = POLICY.clean(raw).to_string();
    ABSOLUTE_LINK
        .replace_all(&clean, r#"<a href="$1" rel="nofollow noopener" target="_blank">"#)
        .trim()
        .to_string()
}

pub fn plain_text(body: &str, format: &str) -> String {
    if format != FORMAT_HTML {
        return body.to_string();
    }
    let text = ANY_TAG.replace_all(&BLOCK_END.replace_all(body, "\n"), "").to_string();
    unescape(&text).trim().to_string()
}

fn unescape(text: &str) -> String {
    text.replace("&nbsp;", "\u{a0}")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&amp;", "&")
}

/// The article as HTML: sanitized again, or plain text as paragraphs.
pub fn body_html(body: &str, format: &str) -> String {
    if format == FORMAT_HTML {
        return sanitize_html(body);
    }
    body.replace("\r\n", "\n")
        .split("\n\n")
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| format!("<p>{}</p>", escape(part).replace('\n', "<br>")))
        .collect()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&#34;")
        .replace('\'', "&#39;")
}

/// Stores an editor image; returns its URL or a lang key.
pub async fn store_news_image(data: Vec<u8>) -> laravel::Result<Result<String, &'static str>> {
    let mime = match images::sniff(&data, (image_max_mb("news").await? as usize) << 20) {
        Ok(mime) => mime,
        Err(Problem::Missing) => return Ok(Err("news.errors.image_missing")),
        Err(Problem::TooLarge) => return Ok(Err("news.errors.image_too_large")),
        Err(Problem::BadType) => return Ok(Err("news.errors.image_type")),
    };
    let ext = match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        _ => "webp",
    };
    let name = store(NEWS_IMAGE_FOLDER, &images::random_name(ext), data).await?;
    Ok(Ok(format!("{NEWS_IMAGE_PATH}{name}")))
}

/// An editor image and its content type; `None` for an unknown name.
pub async fn news_image(name: &str) -> Option<(Vec<u8>, &'static str)> {
    if !IMAGE_NAME.is_match(name) {
        return None;
    }
    let data = storage::get(&format!("{NEWS_IMAGE_FOLDER}/{name}")).await.ok()?;
    let mime = match name.rsplit('.').next() {
        Some("png") => "image/png",
        Some("jpg") => "image/jpeg",
        _ => "image/webp",
    };
    Some((data.to_vec(), mime))
}

async fn store(folder: &str, name: &str, data: Vec<u8>) -> laravel::Result<String> {
    storage::put(&format!("{folder}/{name}"), data).await?;
    Ok(name.to_string())
}

async fn remove(folder: &str, name: &str) {
    if let Err(error) = storage::delete(&format!("{folder}/{name}")).await {
        tracing::warn!(%error, folder, "remove content image");
    }
}

// ---------------------------------------------------------- notifications

const NOTIFY_BATCH: u64 = 500;
const NOTIFY_LEASE_SECONDS: i64 = 300;

/// Tells every member about articles whose publication time has come
/// (scheduler). Each article is leased so two runs never notify twice,
/// and a cursor lets a crashed run resume. Returns (articles, notifications).
pub async fn notify_due() -> laravel::Result<(u64, u64)> {
    let due = News::query()
        .filter(News::published_at.le(now_second()) & News::notified_at.is_null())
        .order_by(News::published_at)
        .limit(20)
        .get()
        .await?;
    let settings = Settings::load().await?;
    let notifying = settings.feature("news") && settings.feature("notifications");
    let (mut articles, mut written) = (0, 0);
    for row in due {
        let Some(cursor) = lease(row.id).await? else {
            continue;
        };
        if notifying {
            match notify_members(&row, cursor).await? {
                (count, true) => written += count,
                (count, false) => {
                    written += count;
                    continue;
                }
            }
        }
        // Still published: one moved back to draft is told about again
        // when it goes out.
        db::table("news")
            .filter(col("id").eq(row.id) & col("published_at").le(now_second()))
            .update(values! { notified_at: laravel::now().timestamp(), notify_lease_until: None::<Timestamp> })
            .await?;
        articles += 1;
    }
    Ok((articles, written))
}

fn lease_until() -> Timestamp {
    laravel::now().timestamp() + laravel::time::SignedDuration::from_secs(NOTIFY_LEASE_SECONDS)
}

async fn lease(id: u64) -> laravel::Result<Option<u64>> {
    let now = laravel::now().timestamp();
    let taken = db::table("news")
        .filter(
            col("id").eq(id)
                & col("published_at").le(now_second())
                & col("notified_at").is_null()
                & (col("notify_lease_until").is_null() | col("notify_lease_until").lt(now)),
        )
        .update(values! { notify_lease_until: lease_until() })
        .await?;
    if taken == 0 {
        return Ok(None);
    }
    Ok(Some(
        db::table("news")
            .filter(col("id").eq(id))
            .value::<u64>("notify_cursor")
            .await?
            .unwrap_or(0),
    ))
}

/// Writes the notifications in batches; false when another run took the
/// article over (the lease expired) or it is no longer published.
async fn notify_members(row: &News, mut cursor: u64) -> laravel::Result<(u64, bool)> {
    let data = json!({ "url": format!("/news/{}", row.id) });
    let body = excerpt_of(&plain_text(&row.body, &row.format), 120);
    let mut titles: HashMap<String, String> = HashMap::new();
    let mut written = 0;
    loop {
        let members: Vec<(u64, String)> = db::table("users")
            .select(["id", "locale"])
            .filter(col("id").gt(cursor) & col("suspended_at").is_null() & col("terms_accepted_at").is_not_null())
            .order_by(col("id").asc())
            .limit(NOTIFY_BATCH)
            .get()
            .await?;
        let Some(last) = members.last() else {
            return Ok((written, true));
        };
        let next = last.0;
        let batch: Vec<_> = members
            .iter()
            .map(|(id, locale)| {
                let title = titles
                    .entry(locale.clone())
                    .or_insert_with(|| {
                        lang::get_with(
                            locale,
                            "notification.news.published.title",
                            &[("title", row.title.clone())],
                        )
                    })
                    .clone();
                values! {
                    user_id: *id,
                    "type": "news.published",
                    title: title,
                    body: &body,
                    data: data.clone(),
                    created_at: laravel::now().timestamp(),
                }
            })
            .collect();
        let count = batch.len() as u64;
        let from = cursor;
        let moved = db::transaction(async |_| {
            let moved = db::table("news")
                // An article moved back to draft or to a later time stops
                // here, and resumes from this cursor when it goes out.
                .filter(col("id").eq(row.id) & col("notify_cursor").eq(from) & col("published_at").le(now_second()))
                .update(values! { notify_cursor: next, notify_lease_until: lease_until() })
                .await?;
            if moved > 0 {
                db::table("notifications").insert(batch).await?;
            }
            Ok::<_, laravel::Error>(moved > 0)
        })
        .await?;
        if !moved {
            return Ok((written, false));
        }
        written += count;
        cursor = next;
    }
}

/// The admin zone news times are entered in, with its offset.
pub fn zone_label(zone: &str) -> String {
    let offset = laravel::now()
        .in_tz(zone)
        .map(|now| now.strftime("%:z").to_string())
        .unwrap_or_default();
    format!("{zone} (UTC{offset})")
}

pub async fn display_zone() -> laravel::Result<String> {
    Ok(timezones::display_zone(
        "",
        &Settings::load().await?.string("app.display_timezone"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_links_stay_inside_or_go_to_http() {
        assert!(valid_banner_link("/news/3"));
        assert!(valid_banner_link("https://example.com/a"));
        assert!(!valid_banner_link("//evil.example"));
        assert!(!valid_banner_link("/\t/evil.example"));
        assert!(!valid_banner_link("javascript:alert(1)"));
        assert!(!valid_banner_link("https://"));
    }

    #[test]
    fn news_html_keeps_only_the_editor_formatting() {
        let clean = sanitize_html(
            r#"<p style="text-align: center; color: red">Hi <script>x()</script><b onclick="y()">there</b></p><a href="https://example.com">out</a><a href="/news/1">in</a><img src="https://evil/x.png"><img src="/media/news/0123456789abcdef0123456789abcdef.png" alt="a">"#,
        );
        assert!(!clean.contains("script") && !clean.contains("onclick") && !clean.contains("evil"));
        assert!(
            clean.contains(r#"<p style="text-align: center">Hi <b>there</b></p>"#),
            "{clean}"
        );
        assert!(clean.contains(r#"<a href="https://example.com" rel="nofollow noopener" target="_blank">out</a>"#));
        assert!(clean.contains(r#"<a href="/news/1" rel="nofollow">in</a>"#));
        assert!(clean.contains("/media/news/0123456789abcdef0123456789abcdef.png"));
    }

    #[test]
    fn excerpts_cut_at_a_word() {
        assert_eq!(excerpt_of("short text", 50), "short text");
        assert_eq!(excerpt_of("one two three four five six", 15), "one two three…");
        assert_eq!(plain_text("<p>a &amp; b</p><p>c</p>", FORMAT_HTML), "a & b\nc");
        assert_eq!(
            body_html("a <b>\nb\n\nc", FORMAT_TEXT),
            "<p>a &lt;b&gt;<br>b</p><p>c</p>"
        );
        assert_eq!(reading_minutes("word "), 1);
    }
}
