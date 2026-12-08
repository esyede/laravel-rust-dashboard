//! Zero-filled daily counts for the dashboards' KPIs and charts.

use laravel::cache;
use laravel::db::{self, Condition, col};
use laravel::time::civil::Date;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Series(pub Vec<DayCount>);

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DayCount {
    pub day: Date,
    pub count: i64,
}

/// A change badge. `hint` is a translation key; `hint_count` fills its
/// `:count` (the "added in the last n days" hint).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Trend {
    pub tone: &'static str,
    pub up: bool,
    pub down: bool,
    pub text: String,
    pub hint: &'static str,
    pub hint_count: usize,
}

impl Trend {
    fn new(tone: &'static str, text: String) -> Self {
        Self {
            tone,
            up: false,
            down: false,
            text,
            hint: "",
            hint_count: 0,
        }
    }

    fn up(text: String) -> Self {
        Self {
            up: true,
            ..Self::new("success", text)
        }
    }

    fn down(text: String) -> Self {
        Self {
            down: true,
            ..Self::new("warning", text)
        }
    }

    fn hinted(self, hint: &'static str) -> Self {
        Self { hint, ..self }
    }

    /// A month-over-month change in percent; without a previous month, the
    /// new count itself (nil when there is none).
    pub fn month(delta: Option<i64>, new: i64) -> Option<Self> {
        match delta {
            None if new > 0 => Some(Self::up(format!("+{new}")).hinted("ui.trend.month_new")),
            None => None,
            Some(delta) if delta > 0 => Some(Self::up(format!("+{delta}%")).hinted("ui.trend.month")),
            Some(delta) if delta < 0 => Some(Self::down(format!("{delta}%")).hinted("ui.trend.month")),
            Some(_) => Some(Self::new("success", "0%".into())),
        }
    }
}

impl Series {
    pub fn total(&self) -> i64 {
        self.0.iter().map(|day| day.count).sum()
    }

    /// The sum of the `n` days ending `offset` days before the last one.
    pub fn window(&self, n: usize, offset: usize) -> i64 {
        let end = self.0.len().saturating_sub(offset);
        self.0[end.saturating_sub(n)..end].iter().map(|day| day.count).sum()
    }

    pub fn counts(&self) -> Vec<i64> {
        self.0.iter().map(|day| day.count).collect()
    }

    /// The busiest day (the first on ties), when any day has a count.
    pub fn peak(&self) -> Option<&DayCount> {
        self.0
            .iter()
            .fold(None, |best: Option<&DayCount>, day| match best {
                Some(best) if best.count >= day.count => Some(best),
                _ => Some(day),
            })
            .filter(|day| day.count > 0)
    }

    /// The busiest day as "30 Nov", or a dash.
    pub fn busiest(&self) -> String {
        self.peak().map_or_else(|| "—".into(), |day| short_day(day.day))
    }

    /// The last 7 days against the 7 before; nil when both are empty.
    pub fn week_trend(&self) -> Option<Trend> {
        let (current, previous) = (self.window(7, 0), self.window(7, 7));
        let trend = match (current, previous) {
            (0, 0) => return None,
            (_, 0) => Trend::up(format!("+{current}")),
            _ => match (current - previous) * 100 / previous {
                pct if pct > 0 => Trend::up(format!("+{pct}%")),
                pct if pct < 0 => Trend::down(format!("{pct}%")),
                pct => Trend::new("muted", format!("{pct}%")),
            },
        };
        Some(trend.hinted("ui.trend.week"))
    }

    /// A "+n" badge for a creation series; nil when nothing was added.
    pub fn added(&self) -> Option<Trend> {
        let total = self.total();
        (total > 0).then(|| Trend {
            hint_count: self.0.len(),
            ..Trend::up(format!("+{total}")).hinted("ui.trend.added")
        })
    }

    /// The sparkline's area and line paths in a 100×34 box.
    pub fn sparkline(&self) -> Option<(String, String)> {
        let counts = self.counts();
        if counts.len() < 2 {
            return None;
        }
        let peak = counts.iter().copied().max().unwrap_or(0).max(1) as f64;
        let last = (counts.len() - 1) as f64;
        let points: Vec<String> = counts
            .iter()
            .enumerate()
            .map(|(i, count)| {
                format!(
                    "{:.1},{:.1}",
                    i as f64 * 100.0 / last,
                    32.0 - *count as f64 * 29.0 / peak
                )
            })
            .collect();
        let line = format!("M{}", points.join(" L"));
        Some((format!("{line} L100,34 L0,34 Z"), line))
    }

    /// The JSON `AdminLTE.lineChart` reads from `data-line-chart`.
    pub fn chart(&self, label: &str, height: u32) -> String {
        let labels: Vec<String> = self.0.iter().map(|day| short_day(day.day)).collect();
        let mut config = serde_json::json!({
            "label": label,
            "height": height,
            "labels": labels,
            "series": [{ "name": label, "data": self.counts() }],
        });
        // The last point is tagged ("2 Dec · 0"); at zero the tag sits on
        // the axis labels and says nothing the stat band does not.
        if self.0.last().is_some_and(|day| day.count == 0) {
            config["marker"] = false.into();
        }
        config.to_string()
    }
}

fn short_day(day: Date) -> String {
    format!("{} {}", day.day(), MONTHS[day.month() as usize - 1])
}

/// Rows of `table` per day of `zone` over the last `days` days (by
/// `created_at`), today last. The closed days are counted in one query and
/// cached until midnight under `key`; only today is counted on every call.
pub async fn daily_counts(
    key: &str,
    zone: &str,
    table: &'static str,
    filter: Option<Condition>,
    days: usize,
) -> laravel::Result<Series> {
    let today = laravel::now().in_tz(zone)?.date();
    let start = today.checked_sub((days as i64 - 1).days())?;
    let mut bounds = Vec::with_capacity(days + 1);
    for i in 0..=days {
        bounds.push(start.checked_add((i as i64).days())?.in_tz(zone)?.into());
    }

    let cache_key = format!("series.{today}.{zone}.{key}");
    let mut counts: Vec<i64> = cache::get(&cache_key).await?.unwrap_or_default();
    if counts.len() != days - 1 {
        counts = count_days(table, filter.clone(), &bounds[..days]).await?;
        let midnight: Timestamp = bounds[days];
        let ttl = (midnight.as_second() - laravel::now().timestamp().as_second()).max(0) + 60;
        cache::put(&cache_key, &counts, ttl.seconds()).await?;
    }
    counts.extend(count_days(table, filter, &bounds[days - 1..]).await?);

    let mut series = Vec::with_capacity(days);
    for (i, count) in counts.into_iter().enumerate() {
        series.push(DayCount {
            day: start.checked_add((i as i64).days())?,
            count,
        });
    }
    Ok(Series(series))
}

/// Rows per day between consecutive `bounds`, in one query: a
/// `count(case …)` column per day over the whole range, instead of a query
/// per day. Every series counts `created_at`, so it is written in the SQL.
async fn count_days(table: &'static str, filter: Option<Condition>, bounds: &[Timestamp]) -> laravel::Result<Vec<i64>> {
    let days = bounds.len().saturating_sub(1);
    if days == 0 {
        return Ok(Vec::new());
    }
    let columns: Vec<_> = bounds
        .windows(2)
        .enumerate()
        .map(|(i, pair)| {
            let (from, to) = (pair[0], pair[1]);
            db::raw!("count(case when created_at >= {from} and created_at < {to} then 1 end)").alias(format!("d{i}"))
        })
        .collect();
    let (first, last) = (bounds[0], bounds[days]);
    let row = db::table(table)
        .select(columns)
        .filter(col("created_at").ge(first) & col("created_at").lt(last))
        .filter(filter)
        .into_query()
        .select_one()
        .await?;
    let mut counts = Vec::with_capacity(days);
    for i in 0..days {
        let count = match &row {
            Some(row) => row.try_get::<Option<i64>>(i)?.unwrap_or(0),
            None => 0,
        };
        counts.push(count);
    }
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(counts: &[i64]) -> Series {
        let start: Date = "2026-11-01".parse().unwrap();
        Series(
            counts
                .iter()
                .enumerate()
                .map(|(i, count)| DayCount {
                    day: start.checked_add((i as i64).days()).unwrap(),
                    count: *count,
                })
                .collect(),
        )
    }

    #[test]
    fn windows_and_trends() {
        let week = |a: i64, b: i64| series(&[[a; 7], [b; 7]].concat());
        assert_eq!(week(1, 2).window(7, 0), 14);
        assert_eq!(week(1, 2).window(7, 7), 7);
        assert_eq!(week(1, 2).week_trend().map(|t| t.text), Some("+100%".into()));
        assert_eq!(
            week(2, 1).week_trend().map(|t| (t.text, t.down)),
            Some(("-50%".into(), true))
        );
        assert_eq!(week(0, 3).week_trend().map(|t| t.text), Some("+21".into()));
        assert_eq!(week(0, 0).week_trend(), None);
        assert_eq!(series(&[0, 0]).added(), None);
        assert_eq!(
            series(&[1, 2]).added().map(|t| (t.text, t.hint_count)),
            Some(("+3".into(), 2))
        );
    }

    #[test]
    fn peak_is_the_first_busiest_day() {
        assert_eq!(
            series(&[0, 3, 3]).peak().map(|d| d.day.to_string()),
            Some("2026-11-02".into())
        );
        assert!(series(&[0, 0]).peak().is_none());
    }

    #[test]
    fn sparkline_and_chart_config() {
        let (area, line) = series(&[0, 2]).sparkline().unwrap();
        assert_eq!(line, "M0.0,32.0 L100.0,3.0");
        assert_eq!(area, "M0.0,32.0 L100.0,3.0 L100,34 L0,34 Z");
        let chart: serde_json::Value = serde_json::from_str(&series(&[1, 0]).chart("Signups", 240)).unwrap();
        assert_eq!(chart["labels"][0], "1 Nov");
        assert_eq!(chart["marker"], false);
    }

    #[test]
    fn month_trend() {
        assert_eq!(Trend::month(None, 3).map(|t| t.text), Some("+3".into()));
        assert_eq!(Trend::month(None, 0), None);
        assert_eq!(Trend::month(Some(-20), 4).map(|t| t.text), Some("-20%".into()));
    }
}
