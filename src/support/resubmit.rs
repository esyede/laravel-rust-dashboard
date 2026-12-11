//! A create that repeats one made moments ago is taken for a double
//! submit (a retry, or a client past the page's busy guard) and answered
//! with the row already made.

use laravel::time::Timestamp;

const WINDOW: std::time::Duration = std::time::Duration::from_secs(10);

/// Rows created after this are recent enough to be the same submit.
pub fn cutoff() -> Timestamp {
    Timestamp::from(laravel::now() - WINDOW)
}
