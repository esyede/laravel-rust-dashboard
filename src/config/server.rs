use laravel::config::server::Server;
use laravel::config::{self, Env};

/// `APP_HOST` and `APP_PORT` are older names of `SERVER_HOST` and
/// `SERVER_PORT`.
#[config::section]
fn server(env: &Env) -> Server {
    let mut server = Server::from_env(env);
    if env.get::<String>("SERVER_HOST").is_none()
        && let Some(host) = env.get("APP_HOST")
    {
        server.host = host;
    }
    if env.get::<String>("SERVER_PORT").is_none()
        && let Some(port) = env.get("APP_PORT")
    {
        server.port = port;
    }
    server
}
