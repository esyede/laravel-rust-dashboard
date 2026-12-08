//! The server log viewer's files (PRD M8-3, I11): only `*.log` names
//! directly inside `storage/logs` are ever opened. Entries are read in both
//! the framework's text format (`2026-12-08T10:15:23.946163Z INFO …`) and
//! the Go version's (`[2026-12-08 10:15:23.946] local.info: …`).

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::LazyLock;

use laravel::time::Timestamp;
use regex::Regex;
use serde::Serialize;

/// How much of a file's end the cross-file search reads.
pub const TAIL_BYTES: u64 = 512 * 1024;
/// How much of a file one page of entries reads (its newest part).
const SCAN_BYTES: u64 = 64 << 20;
/// How much of each end of a file the day span reads.
const SPAN_BYTES: u64 = 64 * 1024;

static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_\-.]+\.log$").expect("valid pattern"));
static GO_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\[(\d{4}-\d{2}-\d{2})[ T](\d{2}:\d{2}:\d{2})(?:\.(\d+))?\]\s+([\w-]+)\.(\w+):\s?(.*)$")
        .expect("valid pattern")
});
static HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d{4}-\d{2}-\d{2})T(\d{2}:\d{2}:\d{2})(?:\.(\d+))?Z\s+([A-Za-z]+)\s+(.*)$").expect("valid pattern")
});

/// The buckets the viewer filters and counts by.
pub const LEVEL_GROUPS: [&str; 4] = ["error", "warning", "info", "debug"];

/// Folds a raw level into one of `LEVEL_GROUPS`.
pub fn level_group(level: &str) -> &'static str {
    match level.to_ascii_lowercase().as_str() {
        "error" | "critical" | "alert" | "emergency" | "panic" | "fatal" => "error",
        "warning" | "warn" => "warning",
        "info" | "notice" => "info",
        _ => "debug",
    }
}

/// The first line of an entry, parsed.
#[derive(Debug, PartialEq)]
pub struct Header {
    /// `YYYY-MM-DD HH:MM:SS.mmm`, in UTC.
    pub stamp: String,
    pub env: String,
    pub level: String,
    pub message: String,
}

pub fn header(line: &str) -> Option<Header> {
    // Most lines are continuations (stack traces): skip the regexes for them.
    let first = line.bytes().next()?;
    if first != b'[' && !first.is_ascii_digit() {
        return None;
    }
    let millis = |fraction: Option<regex::Match>| {
        let digits = fraction.map(|m| m.as_str()).unwrap_or("");
        format!("{:0<3}", &digits[..digits.len().min(3)])
    };
    if let Some(m) = GO_HEADER.captures(line) {
        return Some(Header {
            stamp: format!("{} {}.{}", &m[1], &m[2], millis(m.get(3))),
            env: m[4].to_string(),
            level: m[5].to_ascii_lowercase(),
            message: m[6].to_string(),
        });
    }
    let m = HEADER.captures(line)?;
    Some(Header {
        stamp: format!("{} {}.{}", &m[1], &m[2], millis(m.get(3))),
        env: String::new(),
        level: m[4].to_ascii_lowercase(),
        message: m[5].to_string(),
    })
}

/// Narrows entries by time: `from`/`to` are inclusive `YYYY-MM-DD` days,
/// `hour_from`/`hour_to` inclusive hours ("00"–"23"). An hour range may wrap
/// midnight ("22" → "02"). The default matches every entry.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Window {
    pub from: Option<String>,
    pub to: Option<String>,
    pub hour_from: Option<String>,
    pub hour_to: Option<String>,
}

impl Window {
    /// Whether an entry stamped `YYYY-MM-DD HH:…` falls in the window; with
    /// any bound set, entries without a stamp never do.
    pub fn contains(&self, stamp: &str) -> bool {
        if *self == Window::default() {
            return true;
        }
        if stamp.len() < 13 {
            return false;
        }
        let (day, hour) = (&stamp[..10], &stamp[11..13]);
        if self.from.as_deref().is_some_and(|from| day < from) || self.to.as_deref().is_some_and(|to| day > to) {
            return false;
        }
        match (self.hour_from.as_deref(), self.hour_to.as_deref()) {
            (None, None) => true,
            (None, Some(to)) => hour <= to,
            (Some(from), None) => hour >= from,
            (Some(from), Some(to)) if from <= to => hour >= from && hour <= to,
            (Some(from), Some(to)) => hour >= from || hour <= to,
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Window::default()
    }
}

#[derive(Serialize)]
pub struct LogFile {
    pub name: String,
    pub size: u64,
    pub modified: Option<Timestamp>,
    /// Days of the first and last entry, when found near the file's ends.
    pub first: Option<String>,
    pub last: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    /// 1-based position in the file (of the part read).
    pub index: usize,
    pub time: String,
    pub env: String,
    pub level: String,
    pub group: &'static str,
    pub message: String,
    pub extra: String,
}

/// One page of a file's entries, newest first.
#[derive(Debug, Default)]
pub struct EntryPage {
    pub entries: Vec<Entry>,
    /// Entries per level group, after the search and time window.
    pub counts: BTreeMap<&'static str, usize>,
    /// Entries matching every filter (the levels too).
    pub total: usize,
    /// The file is bigger than one view reads; only its newest part was.
    pub truncated: bool,
}

pub struct EntryQuery<'a> {
    pub search: Option<&'a str>,
    pub levels: &'a [&'a str],
    pub window: &'a Window,
    pub page: usize,
    pub per_page: usize,
}

#[derive(Debug, Serialize)]
pub struct Match {
    pub file: String,
    pub line: usize,
    pub text: String,
}

pub struct Tail {
    pub text: String,
    /// Whether the file is longer than what `text` holds.
    pub truncated: bool,
}

pub fn dir() -> PathBuf {
    laravel::config().app.storage_path("logs")
}

pub fn valid_name(name: &str) -> bool {
    NAME.is_match(name) && !name.starts_with('.')
}

/// The files, newest name first.
pub fn list() -> Vec<LogFile> {
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return Vec::new();
    };
    let mut files: Vec<LogFile> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let meta = entry.metadata().ok()?;
            if !meta.is_file() || !valid_name(&name) {
                return None;
            }
            let (first, last) = span(&entry.path(), meta.len());
            Some(LogFile {
                name,
                size: meta.len(),
                modified: meta.modified().ok().and_then(|at| Timestamp::try_from(at).ok()),
                first,
                last,
            })
        })
        .collect();
    files.sort_by(|a, b| b.name.cmp(&a.name));
    files
}

pub fn total_size() -> u64 {
    list().iter().map(|file| file.size).sum()
}

/// The path of a listed file; `None` for any other name, a directory, or a
/// link that leads out of the log folder.
pub fn resolve(name: &str) -> Option<PathBuf> {
    if !valid_name(name) {
        return None;
    }
    let path = dir().join(name);
    let real = path.canonicalize().ok()?;
    let root = dir().canonicalize().ok()?;
    (real.is_file() && real.parent() == Some(root.as_path())).then_some(path)
}

/// The last `TAIL_BYTES` of a file, starting at a whole line.
pub fn tail(name: &str) -> Option<Tail> {
    let mut file = std::fs::File::open(resolve(name)?).ok()?;
    let size = file.metadata().ok()?.len();
    let start = size.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::with_capacity((size - start) as usize);
    file.read_to_end(&mut bytes).ok()?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if start > 0
        && let Some(newline) = text.find('\n')
    {
        text.drain(..=newline);
    }
    Some(Tail {
        text,
        truncated: start > 0,
    })
}

/// The day of the first entry near the start of the file and of the last
/// near its end, reading at most `SPAN_BYTES` from each end.
fn span(path: &std::path::Path, size: u64) -> (Option<String>, Option<String>) {
    let Ok(mut file) = std::fs::File::open(path) else {
        return (None, None);
    };
    let length = size.min(SPAN_BYTES);
    let mut read = |offset: u64| {
        let mut bytes = vec![0; length as usize];
        let n = file
            .seek(SeekFrom::Start(offset))
            .and_then(|_| file.read(&mut bytes))
            .unwrap_or(0);
        String::from_utf8_lossy(&bytes[..n]).into_owned()
    };
    let day = |line: &str| header(line.trim_end_matches('\r')).map(|h| h.stamp[..10].to_string());
    let first = read(0).lines().find_map(day);
    let last = read(size - length).lines().rev().find_map(day);
    (first, last)
}

/// Where one entry sits in the file, without keeping its text in memory.
struct EntryRef {
    start: u64,
    end: u64,
    group: &'static str,
    stamp: String,
    hit: bool,
}

/// One page of a file's entries, newest first: one streaming pass records
/// each entry's byte range, level group and search hit; only the requested
/// page is read back. `None` for any name `resolve` refuses.
pub fn entries(name: &str, query: &EntryQuery) -> Option<EntryPage> {
    let mut file = std::fs::File::open(resolve(name)?).ok()?;
    let size = file.metadata().ok()?.len();
    let mut page = EntryPage {
        counts: LEVEL_GROUPS.iter().map(|group| (*group, 0)).collect(),
        ..Default::default()
    };
    // A huge file is read from its newest part only, at the next line.
    let mut offset = size.saturating_sub(SCAN_BYTES);
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut reader = BufReader::with_capacity(64 * 1024, &file);
    let mut line = Vec::new();
    if offset > 0 {
        page.truncated = true;
        offset += reader.read_until(b'\n', &mut line).ok()? as u64;
    }

    let mut refs: Vec<EntryRef> = Vec::new();
    loop {
        line.clear();
        let n = reader.read_until(b'\n', &mut line).ok()?;
        if n == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        let parsed = header(text);
        if parsed.is_some() || refs.is_empty() {
            if parsed.is_none() && text.trim().is_empty() {
                offset += n as u64;
                continue;
            }
            let (group, stamp) = parsed
                .map(|h| (level_group(&h.level), h.stamp))
                .unwrap_or(("debug", String::new()));
            refs.push(EntryRef {
                start: offset,
                end: offset,
                group,
                stamp,
                hit: false,
            });
        }
        let current = refs.last_mut().expect("an entry");
        current.end = offset + n as u64;
        if let Some(search) = query.search
            && !current.hit
            && text.contains(search)
        {
            current.hit = true;
        }
        offset += n as u64;
    }

    let selected: Vec<usize> = (0..refs.len())
        .rev()
        .filter(|&i| {
            let entry = &refs[i];
            if (query.search.is_some() && !entry.hit) || !query.window.contains(&entry.stamp) {
                return false;
            }
            *page.counts.entry(entry.group).or_default() += 1;
            query.levels.is_empty() || query.levels.contains(&entry.group)
        })
        .collect();
    page.total = selected.len();

    let per_page = query.per_page.max(1);
    let last_page = selected.len().div_ceil(per_page).max(1);
    let from = (query.page.clamp(1, last_page) - 1) * per_page;
    for &i in selected.iter().skip(from).take(per_page) {
        let entry = &refs[i];
        let mut bytes = vec![0; (entry.end - entry.start) as usize];
        file.seek(SeekFrom::Start(entry.start)).ok()?;
        file.read_exact(&mut bytes).ok()?;
        page.entries.push(parse_entry(i + 1, &String::from_utf8_lossy(&bytes)));
    }
    Some(page)
}

fn parse_entry(index: usize, raw: &str) -> Entry {
    let raw = raw.trim_end_matches(['\r', '\n']);
    let (head, extra) = raw.split_once('\n').unwrap_or((raw, ""));
    let head = head.trim_end_matches('\r');
    let extra = extra.trim_end().to_string();
    match header(head) {
        Some(h) => Entry {
            index,
            group: level_group(&h.level),
            time: h.stamp,
            env: h.env,
            level: h.level,
            message: h.message,
            extra,
        },
        None => Entry {
            index,
            time: String::new(),
            env: String::new(),
            level: "log".into(),
            group: "debug",
            message: head.to_string(),
            extra,
        },
    }
}

/// A literal search over the tail of every file, most recently written
/// first, stopping at `limit` matches (the bool: whether it stopped).
/// Continuation lines belong to the entry above them for the window.
pub fn search_all(query: &str, window: &Window, limit: usize) -> (Vec<Match>, bool) {
    let mut files = list();
    files.sort_by_key(|file| std::cmp::Reverse(file.modified));
    let mut matches = Vec::new();
    for file in files {
        let Some(tail) = tail(&file.name) else {
            continue;
        };
        let mut stamp = String::new();
        for (i, line) in tail.text.lines().enumerate() {
            if let Some(h) = header(line) {
                stamp = h.stamp;
            }
            if !line.contains(query) || !window.contains(&stamp) {
                continue;
            }
            matches.push(Match {
                file: file.name.clone(),
                line: i + 1,
                text: line.to_string(),
            });
            if matches.len() >= limit {
                return (matches, true);
            }
        }
    }
    (matches, false)
}

pub fn delete(name: &str) -> bool {
    resolve(name).is_some_and(|path| std::fs::remove_file(path).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_log_names_are_valid() {
        assert!(valid_name("laravel.log"));
        assert!(valid_name("app-2026-12-08.log"));
        for name in [
            "../.env",
            "/etc/passwd.log",
            ".env",
            "a/b.log",
            "x.txt",
            "..log",
            ".hidden.log",
            "",
        ] {
            assert!(!valid_name(name), "{name}");
        }
    }

    #[test]
    fn reads_both_header_formats() {
        let ours = header("2026-12-08T10:15:23.946163Z WARN request{id=1}: app::mail: slow").expect("framework line");
        assert_eq!(ours.stamp, "2026-12-08 10:15:23.946");
        assert_eq!((ours.level.as_str(), level_group(&ours.level)), ("warn", "warning"));
        assert_eq!(ours.message, "request{id=1}: app::mail: slow");

        let go = header("[2026-11-20 13:30:14.74] local.ERROR: boom").expect("go line");
        assert_eq!(go.stamp, "2026-11-20 13:30:14.740");
        assert_eq!((go.env.as_str(), go.level.as_str()), ("local", "error"));
        assert_eq!(go.message, "boom");

        assert_eq!(header("    at main.rs:42"), None);
        assert_eq!(header("2026 was a year"), None);
    }

    #[test]
    fn windows_bound_days_and_hours() {
        let window = |from: &str, to: &str, hour_from: &str, hour_to: &str| {
            let some = |v: &str| (!v.is_empty()).then(|| v.to_string());
            Window {
                from: some(from),
                to: some(to),
                hour_from: some(hour_from),
                hour_to: some(hour_to),
            }
        };
        assert!(Window::default().contains(""));
        assert!(!window("2026-12-01", "", "", "").contains(""));
        assert!(window("2026-12-01", "2026-12-08", "", "").contains("2026-12-08 23:59:59.000"));
        assert!(!window("2026-12-01", "2026-12-07", "", "").contains("2026-12-08 00:00:00.000"));
        assert!(window("", "", "09", "17").contains("2026-12-08 17:30:00.000"));
        assert!(!window("", "", "09", "17").contains("2026-12-08 18:00:00.000"));
        // Wrapping midnight.
        assert!(window("", "", "22", "02").contains("2026-12-08 23:10:00.000"));
        assert!(window("", "", "22", "02").contains("2026-12-08 01:10:00.000"));
        assert!(!window("", "", "22", "02").contains("2026-12-08 12:00:00.000"));
    }
}
