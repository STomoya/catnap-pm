use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode, header};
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

/// Embedded assets. `no-cache` plus an ETag of the file's hash: browsers keep their copy but check it on each load,
/// so an upgraded binary's scripts are used at once instead of after a cache lifetime.
pub async fn static_file(Path(path): Path<String>, headers: HeaderMap) -> Response {
    // rust-embed only knows the embedded names, so `..` or encoded separators never reach the filesystem.
    let Some(file) = Static::get(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let etag = etag(&file.metadata.sha256_hash());
    let cache = [
        (header::CACHE_CONTROL, "no-cache".to_string()),
        (header::ETAG, etag.clone()),
    ];
    if matches_etag(&headers, &etag) {
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }
    (
        [(header::CONTENT_TYPE, content_type(&path).to_string())],
        cache,
        file.data,
    )
        .into_response()
}

fn etag(hash: &[u8; 32]) -> String {
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    format!("\"{hex}\"")
}

/// `If-None-Match` lists tags separated by commas, possibly weak (`W/"..."`), or `*`.
fn matches_etag(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|t| t.trim().trim_start_matches("W/"))
        .any(|t| t == "*" || t == etag)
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
