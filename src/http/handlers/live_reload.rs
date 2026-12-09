//! `GET /dev/reload`: in local development under `npm run dev`
//! (`DEV_LIVE_RELOAD=true`), an event stream that sends this process's boot
//! id and stays open. When the server restarts the connection drops, the
//! browser reconnects and gets a new id, and `/ui/dev-reload.js` reloads the
//! page. Otherwise a plain 404.

use std::sync::LazyLock;

use laravel::http::sse::{Event, EventStream};
use laravel::prelude::*;

static BOOT_ID: LazyLock<String> = LazyLock::new(|| laravel::now().timestamp().as_nanosecond().to_string());

pub fn enabled() -> bool {
    laravel::config().app.env.as_str() == "local"
        && std::env::var("DEV_LIVE_RELOAD").is_ok_and(|value| matches!(value.as_str(), "true" | "1"))
}

pub async fn show() -> Response {
    if !enabled() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let boot = BOOT_ID.clone();
    // One stream lasts a few minutes, then the browser reconnects: a log
    // line every few minutes per visible tab, not one per second.
    EventStream::channel(async move |sse| {
        sse.send(Event::message(boot)).await?;
        laravel::task::sleep(5.minutes()).await;
        Ok(())
    })
    .without_end_event()
    .with_header("Cache-Control", "no-store")
    .with_header("X-Accel-Buffering", "no")
    .into_response()
}
