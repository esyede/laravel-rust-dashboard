use laravel::http::{Next, middleware};
use laravel::prelude::*;

/// A redirect "back" to a Referer on another host becomes a redirect home:
/// a failed form goes back to where it came from, and a forged Referer must
/// not make that an open redirect. Redirects the app chooses itself (an
/// OAuth sign-in) are left alone: only a target equal to a foreign Referer
/// is rewritten.
#[middleware]
pub async fn no_foreign_back(request: Request, next: Next) -> Response {
    let host = request.header("host").unwrap_or_default().to_string();
    let foreign_referer = request
        .header("referer")
        .filter(|referer| !same_host(referer, &host))
        .map(str::to_string);
    let mut response = next.run(request).await;
    let Some(referer) = foreign_referer else {
        return response;
    };
    for name in ["location", "hx-location"] {
        if response.headers().get(name).and_then(|v| v.to_str().ok()) == Some(referer.as_str()) {
            response.headers_mut().insert(name, "/".parse().expect("static header"));
        }
    }
    response
}

fn same_host(referer: &str, host: &str) -> bool {
    url::Url::parse(referer).ok().is_some_and(|url| {
        let authority = match url.port() {
            Some(port) => format!("{}:{port}", url.host_str().unwrap_or_default()),
            None => url.host_str().unwrap_or_default().to_string(),
        };
        authority == host
    })
}
