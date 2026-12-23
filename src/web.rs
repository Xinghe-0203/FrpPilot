//! Embed the built TypeScript assets into the standalone daemon.
use axum::{
    extract::Request,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use rust_embed::RustEmbed;
#[derive(RustEmbed)]
#[folder = "web/dist"]
struct Web;
pub async fn asset(req: Request) -> Response {
    if req.method() != axum::http::Method::GET && req.method() != axum::http::Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let p = req.uri().path().trim_start_matches('/');
    if p.contains("..") || p.contains('%') {
        return StatusCode::NOT_FOUND.into_response();
    }
    let p = if p.is_empty() { "index.html" } else { p };
    match Web::get(p) {
        Some(content) => {
            let mime = mime_guess::from_path(p).first_or_octet_stream().to_string();
            ([(header::CONTENT_TYPE, mime)], content.data.into_owned()).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
