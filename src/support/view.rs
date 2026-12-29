//! Template helpers registered on MiniJinja: `t`, `tc`, `asset`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use laravel::context::Context;
use laravel::view::minijinja::value::{Kwargs, Value};
use laravel::view::minijinja::{Environment, Error, State};
use sha2::{Digest, Sha256};

use super::lang;

fn locale(state: &State) -> String {
    state
        .lookup("locale")
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| lang::FALLBACK.to_string())
}

fn replacements(kwargs: &Kwargs) -> Result<Vec<(String, String)>, Error> {
    let mut out = Vec::new();
    for name in kwargs.args() {
        let value: Value = kwargs.get(name)?;
        out.push((name.to_string(), value.to_string()));
    }
    Ok(out)
}

pub fn register(env: &mut Environment<'static>) {
    // For an error page outside the `web` group (a 405), where `share_page`
    // has not run; what it shares wins over these.
    env.add_global("locale", lang::FALLBACK);
    env.add_global("app_name", laravel::config().app.name.clone());
    env.add_global("csrf", "");
    env.add_function(
        "t",
        |state: &State, key: &str, kwargs: Kwargs| -> Result<String, Error> {
            let pairs = replacements(&kwargs)?;
            let pairs: Vec<(&str, String)> = pairs.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
            Ok(lang::get_with(&locale(state), key, &pairs))
        },
    );
    env.add_function(
        "tc",
        |state: &State, key: &str, n: i64, kwargs: Kwargs| -> Result<String, Error> {
            let pairs = replacements(&kwargs)?;
            let pairs: Vec<(&str, String)> = pairs.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
            Ok(lang::choice(&locale(state), key, n, &pairs))
        },
    );
    env.add_function("asset", |path: &str| asset_url(path));
    env.add_filter("filesize", |bytes: u64| file_size(bytes));
    env.add_function("timezone_names", || crate::support::timezones::TIMEZONES.to_vec());
    env.add_filter("zone_offset", |zone: &str| crate::support::timezones::offset(zone));
    env.add_filter("initials", |name: &str| crate::support::nav::initials(name));
}

/// A byte count for people: `512 B`, `1.5 KB`, `2.0 MB`.
pub fn file_size(bytes: u64) -> String {
    match bytes {
        b if b >= 1024 * 1024 => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
        b if b >= 1024 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{b} B"),
    }
}

/// The app's root, holding `public/`, `lang/` and `resources/`: the
/// framework's base path (`APP_BASE_PATH`, by default the directory the
/// binary starts from).
pub fn base_path() -> PathBuf {
    if Context::current().is_some() {
        return laravel::config().app.base_path.clone();
    }
    std::env::var_os("APP_BASE_PATH").map_or_else(|| PathBuf::from("."), PathBuf::from)
}

/// `/ui/app.css?v=<content hash>` so a changed file gets a new URL. Hashes
/// are kept for the life of the process, except in local, where an edit
/// to `public/ui` must show on the next page load.
pub fn asset_url(path: &str) -> String {
    static VERSIONS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    let versions = VERSIONS.get_or_init(Default::default);
    let local = Context::current().is_some() && laravel::config().app.env.is_local();
    if !local && let Some(v) = versions.lock().unwrap().get(path) {
        return format!("{path}?v={v}");
    }
    let file = base_path().join("public").join(path.trim_start_matches('/'));
    let Ok(bytes) = std::fs::read(file) else {
        return path.to_string();
    };
    let version = hex::encode(Sha256::digest(&bytes))[..12].to_string();
    if !local {
        versions.lock().unwrap().insert(path.to_string(), version.clone());
    }
    format!("{path}?v={version}")
}
