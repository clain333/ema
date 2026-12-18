//! Self-hosted frontend assets embedded into the binary.

use axum::body::Body;
use axum::extract::Path;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

const INDEX: &str = include_str!("../../web/index.html");
const APP_CSS: &[u8] = include_bytes!("../../web/assets/app.css");
const APP_JS: &[u8] = include_bytes!("../../web/assets/app.js");
const CHAT_JS: &[u8] = include_bytes!("../../web/assets/chat.js");
const CORE_JS: &[u8] = include_bytes!("../../web/assets/core.js");
const PAGES_JS: &[u8] = include_bytes!("../../web/assets/pages.js");
const HIGHLIGHT_JS: &[u8] = include_bytes!("../../web/assets/highlight.min.js");
const FAVICON: &[u8] = include_bytes!("../../web/assets/favicon.svg");
const FONT_BRICOLAGE: &[u8] =
    include_bytes!("../../web/assets/fonts/BricolageGrotesque-normal-400_800.woff2");
const FONT_GEIST_MONO: &[u8] = include_bytes!("../../web/assets/fonts/GeistMono-normal-400_600.woff2");
const FONT_INSTRUMENT: &[u8] =
    include_bytes!("../../web/assets/fonts/InstrumentSans-normal-400_700.woff2");
const FONT_INSTRUMENT_ITALIC: &[u8] =
    include_bytes!("../../web/assets/fonts/InstrumentSans-italic-400_600.woff2");

fn asset(path: &str) -> Option<(&'static [u8], &'static str)> {
    match path {
        "app.css" => Some((APP_CSS, "text/css; charset=utf-8")),
        "app.js" => Some((APP_JS, "text/javascript; charset=utf-8")),
        "chat.js" => Some((CHAT_JS, "text/javascript; charset=utf-8")),
        "core.js" => Some((CORE_JS, "text/javascript; charset=utf-8")),
        "pages.js" => Some((PAGES_JS, "text/javascript; charset=utf-8")),
        "highlight.min.js" => Some((HIGHLIGHT_JS, "text/javascript; charset=utf-8")),
        "favicon.svg" => Some((FAVICON, "image/svg+xml")),
        "fonts/BricolageGrotesque-normal-400_800.woff2" => Some((FONT_BRICOLAGE, "font/woff2")),
        "fonts/GeistMono-normal-400_600.woff2" => Some((FONT_GEIST_MONO, "font/woff2")),
        "fonts/InstrumentSans-normal-400_700.woff2" => Some((FONT_INSTRUMENT, "font/woff2")),
        "fonts/InstrumentSans-italic-400_600.woff2" => {
            Some((FONT_INSTRUMENT_ITALIC, "font/woff2"))
        }
        _ => None,
    }
}

fn response(status: StatusCode, ctype: &'static str, cache: &'static str, body: Vec<u8>) -> Response {
    let mut resp = Response::builder()
        .status(status)
        .body(Body::from(body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    resp
}

pub async fn index() -> Response {
    response(
        StatusCode::OK,
        "text/html; charset=utf-8",
        "no-cache",
        INDEX.as_bytes().to_vec(),
    )
}

pub async fn asset_handler(Path(path): Path<String>) -> Response {
    let clean = path.trim_start_matches('/');
    if clean.contains("..") || clean.contains('\\') {
        return StatusCode::NOT_FOUND.into_response();
    }
    match asset(clean) {
        Some((bytes, ctype)) => {
            let cache = if clean.starts_with("fonts/") {
                "public, max-age=604800"
            } else {
                "no-cache"
            };
            response(StatusCode::OK, ctype, cache, bytes.to_vec())
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
