use axum::extract::Path;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use rust_embed::Embed;

#[derive(Embed)]
#[folder = "src/web/static/"]
struct Static;

const FAVICON: &str = include_str!("../../branding/favicon.svg");
const LOGO: &str = include_str!("../../branding/catnap-logo.svg");
const SVG: &str = "image/svg+xml";
const DAY: &str = "public, max-age=86400";

pub async fn favicon() -> Response {
    (
        [(header::CONTENT_TYPE, SVG), (header::CACHE_CONTROL, DAY)],
        FAVICON,
    )
        .into_response()
}

pub async fn logo() -> Response {
    (
        [(header::CONTENT_TYPE, SVG), (header::CACHE_CONTROL, DAY)],
        LOGO,
    )
        .into_response()
}

pub async fn static_file(Path(path): Path<String>) -> Response {
    // rust-embed only knows the embedded names, so `..` or encoded separators never reach the filesystem.
    let Some(file) = Static::get(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (header::CONTENT_TYPE, content_type(&path)),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        file.data,
    )
        .into_response()
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, ext)| ext) {
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("svg") => SVG,
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
