//! `/admin/logs`: the server log viewer (PRD M8-3, I11). Unknown names,
//! traversal attempts and other files are all a 404.

use laravel::auth::Authenticated;
use laravel::pagination::{Paginator, current_page};
use laravel::prelude::*;
use laravel::time::civil::Date;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::Admin;
use crate::services::activity;
use crate::services::log_files::{self, EntryQuery, LEVEL_GROUPS, Window};
use crate::support::paging;

/// Caps "search all files" results.
pub const SEARCH_LIMIT: usize = 300;

#[laravel::query]
#[derive(Serialize)]
pub struct Filters {
    #[validate(max_length(255))]
    q: Option<String>,
    #[validate(max_length(64))]
    levels: Option<String>,
    from: Option<Date>,
    to: Option<Date>,
    #[validate(max_length(8))]
    hour_from: Option<String>,
    #[validate(max_length(8))]
    hour_to: Option<String>,
    per_page: Option<u64>,
}

/// The filters as the viewer uses them; unknown levels and hours other
/// than "00"–"23" are dropped.
struct Viewer {
    query: String,
    levels: Vec<&'static str>,
    window: Window,
    per_page: u64,
}

impl Viewer {
    fn from(filters: &Filters) -> Self {
        let hour = |value: &Option<String>| {
            value
                .clone()
                .filter(|v| v.len() == 2 && v.parse::<u8>().is_ok_and(|h| h <= 23))
        };
        let (from, to) = match (filters.from, filters.to) {
            (Some(from), Some(to)) if from > to => (Some(to), Some(from)),
            range => range,
        };
        let wanted = filters.levels.as_deref().unwrap_or_default();
        Self {
            query: filters.q.as_deref().unwrap_or_default().trim().to_string(),
            levels: LEVEL_GROUPS
                .into_iter()
                .filter(|group| wanted.split(',').any(|level| level == *group))
                .collect(),
            window: Window {
                from: from.map(|day| day.to_string()),
                to: to.map(|day| day.to_string()),
                hour_from: hour(&filters.hour_from),
                hour_to: hour(&filters.hour_to),
            },
            per_page: paging::per_page(filters.per_page),
        }
    }

    fn pairs(&self, levels: &[&str]) -> Vec<(&'static str, String)> {
        let mut pairs = Vec::new();
        if !self.query.is_empty() {
            pairs.push(("q", self.query.clone()));
        }
        if !levels.is_empty() {
            pairs.push(("levels", levels.join(",")));
        }
        if self.per_page != paging::DEFAULT {
            pairs.push(("per_page", self.per_page.to_string()));
        }
        let window = [
            ("from", &self.window.from),
            ("to", &self.window.to),
            ("hour_from", &self.window.hour_from),
            ("hour_to", &self.window.hour_to),
        ];
        pairs.extend(
            window
                .into_iter()
                .filter_map(|(key, value)| Some((key, value.clone()?))),
        );
        pairs
    }

    fn url(base: &str, pairs: &[(&str, String)]) -> String {
        if pairs.is_empty() {
            return base.to_string();
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish();
        format!("{base}?{query}")
    }

    /// Toggles one level group in the filter ("" = all), back to page 1.
    fn level_url(&self, base: &str, group: &str) -> String {
        let mut next: Vec<&str> = self.levels.iter().copied().filter(|level| *level != group).collect();
        if !group.is_empty() && !self.levels.contains(&group) {
            next.push(group);
        }
        if group.is_empty() {
            next.clear();
        }
        Self::url(base, &self.pairs(&next))
    }

    fn data(&self, base: &str) -> Value {
        let hours: Vec<Value> = (0..24)
            .map(|h| json!([format!("{h:02}"), format!("{h:02}:00")]))
            .collect();
        json!({
            "query": self.query,
            "levels": self.levels,
            "levels_joined": self.levels.join(","),
            "window": self.window,
            "per_page": self.per_page,
            "active": !self.query.is_empty() || !self.window.is_empty(),
            "self_url": Self::url(base, &self.pairs(&self.levels)),
            "hours": hours,
        })
    }
}

fn page_size(view: &Viewer) -> usize {
    view.per_page as usize
}

pub async fn index(
    Authenticated(_admin): Authenticated<Admin>,
    Query(filters): Query<Filters>,
) -> laravel::Result<Response> {
    let view_state = Viewer::from(&filters);
    let mut matches = Value::Null;
    if !view_state.query.is_empty() {
        let (found, capped) = log_files::search_all(&view_state.query, &view_state.window, SEARCH_LIMIT);
        let total = found.len();
        let per_page = page_size(&view_state);
        let last_page = total.div_ceil(per_page).max(1);
        let page = (current_page() as usize).clamp(1, last_page);
        let rows: Vec<_> = found.into_iter().skip((page - 1) * per_page).take(per_page).collect();
        let paginator = Paginator::new(rows, total as u64, per_page as u64, page as u64).with_query_string();
        matches = json!({
            "rows": paginator.items(),
            "total": total,
            "capped": capped,
            "pager": paging::pager(&paginator),
        });
    }
    Ok(view(
        "admin.logs.index",
        data! {
            files => log_files::list(),
            file => "",
            filters => view_state.data("/admin/logs"),
            matches,
            limit => SEARCH_LIMIT,
        },
    )
    .into_response())
}

pub async fn show(
    Authenticated(_admin): Authenticated<Admin>,
    Params(name): Params<String>,
    Query(filters): Query<Filters>,
) -> laravel::Result<Response> {
    let view_state = Viewer::from(&filters);
    let per_page = page_size(&view_state);
    let query = EntryQuery {
        search: Some(view_state.query.as_str()).filter(|q| !q.is_empty()),
        levels: &view_state.levels,
        window: &view_state.window,
        page: current_page() as usize,
        per_page,
    };
    let Some(found) = log_files::entries(&name, &query) else {
        laravel::abort!(404);
    };
    let last_page = found.total.div_ceil(per_page).max(1);
    let page = (current_page() as usize).clamp(1, last_page);
    let paginator = Paginator::new(found.entries, found.total as u64, per_page as u64, page as u64).with_query_string();
    let base = format!(
        "/admin/logs/{}",
        url::form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>()
    );
    let level_buttons: Vec<Value> = LEVEL_GROUPS
        .iter()
        .map(|group| {
            json!({
                "group": group,
                "count": found.counts.get(group).copied().unwrap_or_default(),
                "active": view_state.levels.contains(group),
                "url": view_state.level_url(&base, group),
            })
        })
        .collect();
    Ok(view(
        "admin.logs.index",
        data! {
            files => log_files::list(),
            file => name,
            base,
            filters => view_state.data(&base),
            entries => paginator.items(),
            pager => paging::pager(&paginator),
            all_levels_url => view_state.level_url(&base, ""),
            level_buttons,
            truncated => found.truncated,
        },
    )
    .with_header("Cache-Control", "no-store")
    .into_response())
}

pub async fn destroy(
    Authenticated(admin): Authenticated<Admin>,
    session: Session,
    Params(name): Params<String>,
    request: Request,
) -> laravel::Result<Redirect> {
    if !log_files::delete(&name) {
        laravel::abort!(404);
    }
    let entry = activity::Entry::admin("admin.log_file_deleted", admin.id).with(serde_json::json!({ "file": name }));
    activity::log_admin(&request, admin.id, entry).await;
    session.flash("flash.success", "admin.logs.deleted");
    Ok(Redirect::to("/admin/logs"))
}
