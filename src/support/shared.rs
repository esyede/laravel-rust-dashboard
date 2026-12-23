//! `cache::remember` where the requests of one process that miss together
//! wait for the first to load the value instead of each loading it.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use laravel::cache;
use laravel::prelude::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::{Mutex, MutexGuard};

/// A key takes turns on one of these; two keys on the same one only wait a
/// little longer.
static TURNS: [Mutex<()>; 64] = [const { Mutex::const_new(()) }; 64];

/// How long a request waits for another's load before it loads too, so a
/// stuck one never blocks the rest.
const PATIENCE: Duration = Duration::from_secs(3);

pub async fn remember<T, F, Fut>(key: &str, seconds: i64, load: F) -> laravel::Result<T>
where
    T: Serialize + DeserializeOwned,
    F: FnOnce() -> Fut,
    Fut: Future<Output = laravel::Result<T>>,
{
    if let Ok(Some(kept)) = cache::get::<T>(key).await {
        return Ok(kept);
    }
    let _turn = turn(key).await;
    Box::pin(cache::remember(key, seconds.seconds(), load)).await
}

/// Waits for this process's turn to load `key`; look in the cache again
/// after it. `None` when it took too long: load anyway.
pub async fn turn(key: &str) -> Option<MutexGuard<'static, ()>> {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    let turn = &TURNS[(hasher.finish() % TURNS.len() as u64) as usize];
    tokio::time::timeout(PATIENCE, turn.lock()).await.ok()
}
