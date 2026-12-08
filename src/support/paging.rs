//! List paging shared by every table (Go `support/paging.go`,
//! `views.Pager`): `?per_page=` picks one of the sizes, the footer shows
//! the rows on the page, the total and a window of page links.

use laravel::pagination::Paginator;
use serde_json::{Value, json};

/// The page sizes every table offers.
pub const OPTIONS: [u64; 4] = [10, 25, 50, 100];
pub const DEFAULT: u64 = 10;

/// The requested page size when it is one of `OPTIONS`.
pub fn per_page(requested: Option<u64>) -> u64 {
    requested.filter(|n| OPTIONS.contains(n)).unwrap_or(DEFAULT)
}

/// First, last and a window around the current page; `None` marks a gap.
fn window(page: u64, last: u64) -> Vec<Option<u64>> {
    if last <= 9 {
        return (1..=last).map(Some).collect();
    }
    let (from, to) = match page {
        p if p <= 4 => (2, 6),
        p if p >= last - 3 => (last - 5, last - 1),
        p => (p - 1, p + 1),
    };
    let mut out = vec![Some(1)];
    if from > 2 {
        out.push(None);
    }
    out.extend((from..=to).map(Some));
    if to < last - 1 {
        out.push(None);
    }
    out.push(Some(last));
    out
}

/// The footer of a list: totals and page links that keep the filters.
pub fn pager<T>(paginator: &Paginator<T>) -> Value {
    let last = paginator.last_page().max(1);
    let page = paginator.current_page().clamp(1, last);
    let total = paginator.total();
    let size = paginator.per_page();
    let from = (page - 1) * size + 1;
    let to = (page * size).min(total);
    let links: Vec<Value> = window(page, last)
        .into_iter()
        .map(|n| match n {
            Some(n) => json!({ "n": n, "url": paginator.url(n), "active": n == page }),
            None => json!({ "gap": true }),
        })
        .collect();
    json!({
        "total": total,
        "from": if total > 0 && from <= to { Some(from) } else { None },
        "to": to,
        "page": page,
        "last_page": last,
        "per_page": size,
        "prev": paginator.url(page.saturating_sub(1).max(1)),
        "next": paginator.url((page + 1).min(last)),
        "links": links,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_sizes_are_restricted() {
        assert_eq!(per_page(None), 10);
        assert_eq!(per_page(Some(50)), 50);
        assert_eq!(per_page(Some(7)), 10);
    }

    #[test]
    fn long_lists_show_a_window() {
        assert_eq!(window(3, 5), vec![Some(1), Some(2), Some(3), Some(4), Some(5)]);
        assert_eq!(
            window(10, 20),
            vec![Some(1), None, Some(9), Some(10), Some(11), None, Some(20)]
        );
        assert_eq!(
            window(2, 20),
            vec![Some(1), Some(2), Some(3), Some(4), Some(5), Some(6), None, Some(20)]
        );
    }
}
