//! The server log viewer's files (PRD M8-3, I11): only `*.log` names
//! directly inside `storage/logs` are ever opened.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::LazyLock;

use laravel::time::Timestamp;
use regex::Regex;
use serde::Serialize;

/// How much of a file's end the viewer shows and searches.
pub const TAIL_BYTES: u64 = 512 * 1024;

static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_\-.]+\.log$").expect("valid pattern"));

#[derive(Serialize)]
pub struct LogFile {
    pub name: String,
    pub size: u64,
    pub modified: Option<Timestamp>,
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
            (meta.is_file() && valid_name(&name)).then(|| LogFile {
                name,
                size: meta.len(),
                modified: meta.modified().ok().and_then(|at| Timestamp::try_from(at).ok()),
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

/// Lines of the tail containing `query`, with their line numbers (1-based).
pub fn search(text: &str, query: &str) -> Vec<(usize, String)> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| line.contains(query))
        .map(|(i, line)| (i + 1, line.to_string()))
        .collect()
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
    fn search_numbers_matching_lines() {
        let found = search("one\ntwo error\nthree\nerror four", "error");
        assert_eq!(found, vec![(2, "two error".into()), (4, "error four".into())]);
    }
}
