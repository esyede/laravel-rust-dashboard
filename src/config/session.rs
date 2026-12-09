use laravel::config::session::Session;
use laravel::config::{self, Env};

/// `SESSION_SECURE` is the older name of `SESSION_SECURE_COOKIE`.
#[config::section]
fn session(env: &Env) -> Session {
    let mut session = Session::from_env(env);
    if session.secure.is_none() {
        session.secure = env.get("SESSION_SECURE");
    }
    session
}
