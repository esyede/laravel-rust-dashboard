//! Links sent by mail. They start from `APP_URL`, never from the request's
//! host: a forged `Host` header would otherwise send a sign-in token to a
//! server the attacker controls.

pub fn mailed(path: &str) -> String {
    format!("{}{path}", laravel::config().app.url.trim_end_matches('/'))
}
