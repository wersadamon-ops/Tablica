use super::*;

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
pub(super) struct WebAssets;

pub(super) async fn static_handler(req: Request<Body>) -> Response {
    let raw_path = req.uri().path();
    if raw_path.starts_with("/api/") || raw_path.starts_with("/ws/") {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "Not Found" })),
        )
            .into_response();
    }

    let trimmed = raw_path.trim_start_matches('/');
    let asset_path = if trimmed.is_empty() {
        "index.html"
    } else if trimmed == "moderator" || trimmed == "moderator/" {
        "moderator.html"
    } else if trimmed == "uczen"
        || trimmed == "uczen/"
        || trimmed == "pogotowie"
        || trimmed == "pogotowie/"
    {
        "uczen.html"
    } else {
        trimmed
    };

    if let Some(file) = WebAssets::get(asset_path) {
        return asset_response(asset_path, file.data.into_owned());
    }

    // Fallback SPA dla tras bez rozszerzenia pliku
    if !asset_path.contains('.') {
        if let Some(index) = WebAssets::get("index.html") {
            return asset_response("index.html", index.data.into_owned());
        }
    }

    (StatusCode::NOT_FOUND, "404 Not Found").into_response()
}

fn asset_response(path: &str, bytes: Vec<u8>) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let mut resp = (StatusCode::OK, bytes).into_response();
    if let Ok(ct) = HeaderValue::from_str(mime.as_ref()) {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    let cache_control = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-store, no-cache, must-revalidate"
    };
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    resp
}
