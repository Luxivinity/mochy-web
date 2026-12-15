// Mochy Web: the same YouTube Music + lyrics core as the desktop app, served over http so any browser can be the player.
// Env: PORT (default 8080), HOST (default 0.0.0.0), MOCHY_PASSWORD (optional, turns on a login prompt), MOCHY_USER (default "mochy")

use axum::{
    body::Body,
    extract::{Path, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::Engine;
use futures_util::StreamExt;
use mochy_core::lyrics::models::{LyricsProvider, LyricsQuery};
use mochy_core::lyrics::service::LyricsService;
use mochy_core::youtube::innertube::InnerTube;
use mochy_core::youtube::models::{SongItem, WatchEndpoint};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tower_http::{compression::CompressionLayer, services::ServeDir};

mod update;

#[derive(rust_embed::RustEmbed)]
#[folder = "static/"]
struct Assets;

async fn embedded(uri: axum::http::Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    match Assets::get(path) {
        Some(f) => Response::builder()
            .header(header::CONTENT_TYPE, mime_guess::from_path(path).first_or_octet_stream().as_ref())
            .header(header::CACHE_CONTROL, if path == "index.html" || path == "sw.js" { "no-cache" } else { "public, max-age=3600" })
            .body(Body::from(f.data.into_owned()))
            .unwrap(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Clone)]
struct App {
    yt: Arc<InnerTube>,
    lyrics: Arc<LyricsService>,
    // (user, password) when the site is private
    auth: Option<(String, String)>,
    update: Arc<update::Updates>,
}

type ApiResult = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn fail(e: impl ToString) -> (StatusCode, Json<Value>) {
    (StatusCode::BAD_GATEWAY, Json(json!({ "error": e.to_string() })))
}

fn ok<T: serde::Serialize>(v: T) -> ApiResult {
    serde_json::to_value(v).map(Json).map_err(fail)
}

#[tokio::main]
async fn main() {
    let yt = InnerTube::new();
    let lyrics = LyricsService::new(yt.clone());
    let auth = std::env::var("MOCHY_PASSWORD")
        .ok()
        .filter(|p| !p.is_empty())
        .map(|p| (std::env::var("MOCHY_USER").unwrap_or_else(|_| "mochy".into()), p));
    let state = App { yt, lyrics, auth, update: Default::default() };

    let api = Router::new()
        .route("/home", get(home))
        .route("/search", get(search))
        .route("/search/summary", get(search_summary))
        .route("/suggest", get(suggest))
        .route("/album/:id", get(album))
        .route("/artist/:id", get(artist))
        .route("/playlist/:id", get(playlist))
        .route("/moods", get(moods))
        .route("/next", get(next))
        .route("/lyrics", get(lyrics_handler))
        .route("/img", get(img))
        .route("/update", get(update::check))
        .route("/update/apply", post(update::apply))
        .route("/health", get(|| async { "ok" }));

    let mut app = Router::new().nest("/api", api).route("/stream/:id", get(stream));
    // the web files are baked into the program, unless MOCHY_STATIC points at a folder (handy while editing them)
    app = match std::env::var("MOCHY_STATIC") {
        Ok(dir) if !dir.is_empty() => app.fallback_service(ServeDir::new(dir).append_index_html_on_directories(true)),
        _ => app.fallback(embedded),
    };
    let app = app
        .layer(CompressionLayer::new())
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state);

    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = std::env::var("PORT").unwrap_or_else(|_| "8080".into());
    let addr = format!("{host}:{port}");
    // after an update the old copy is still shutting down, so the new one (started with --wait-instance) retries the port for a while
    let after_update = std::env::args().any(|a| a == "--wait-instance");
    let mut tries = if after_update { 40 } else { 1 };
    let listener = loop {
        match tokio::net::TcpListener::bind(&addr).await {
            Ok(l) => break l,
            Err(_) if tries > 1 => {
                tries -= 1;
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            Err(e) => panic!("bind {addr}: {e}"),
        }
    };
    mochy_core::updater::tidy();
    println!("Mochy Web {} listening on http://{addr}  (Ctrl+C to quit)", update::CURRENT);
    // double-clicking the exe opens the player; headless servers (no desktop GUI) or MOCHY_NO_BROWSER=1 skip it, and so does a restart after an update since the open tab reloads itself
    if !after_update && std::env::var("MOCHY_NO_BROWSER").is_err() && host == "127.0.0.1" && has_desktop_gui() {
        let _ = open::that(format!("http://127.0.0.1:{port}"));
    }
    axum::serve(listener, app)
        .with_graceful_shutdown(async { let _ = tokio::signal::ctrl_c().await; })
        .await
        .unwrap();
}

// optional http basic auth, the browser remembers it so <audio> requests carry it too
async fn guard(State(app): State<App>, req: Request, next: Next) -> Response {
    let Some((user, pass)) = &app.auth else {
        return next.run(req).await;
    };
    if req.uri().path() == "/api/health" {
        return next.run(req).await;
    }
    let expected = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
    let given = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        .map(str::trim);
    if given == Some(expected.as_str()) {
        next.run(req).await
    } else {
        Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .header(header::WWW_AUTHENTICATE, "Basic realm=\"Mochy\", charset=\"UTF-8\"")
            .body(Body::from("Sign in to Mochy"))
            .unwrap()
    }
}

#[derive(Deserialize)]
struct HomeQ {
    params: Option<String>,
    token: Option<String>,
}
async fn home(State(a): State<App>, Query(q): Query<HomeQ>) -> ApiResult {
    let page = match q.token.as_deref() {
        Some(t) => a.yt.home_continuation(t).await,
        None => a.yt.home(q.params.as_deref()).await,
    };
    ok(page.map_err(fail)?)
}

#[derive(Deserialize)]
struct SearchQ {
    q: Option<String>,
    filter: Option<String>,
    token: Option<String>,
}
async fn search(State(a): State<App>, Query(q): Query<SearchQ>) -> ApiResult {
    let r = match q.token.as_deref() {
        Some(t) => a.yt.search_continuation(t).await,
        None => a.yt.search(q.q.as_deref().unwrap_or(""), q.filter.as_deref().unwrap_or("songs")).await,
    };
    ok(r.map_err(fail)?)
}
async fn search_summary(State(a): State<App>, Query(q): Query<SearchQ>) -> ApiResult {
    ok(a.yt.search_summary(q.q.as_deref().unwrap_or("")).await.map_err(fail)?)
}
async fn suggest(State(a): State<App>, Query(q): Query<SearchQ>) -> ApiResult {
    ok(a.yt.search_suggestions(q.q.as_deref().unwrap_or("")).await.map_err(fail)?)
}
async fn album(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    ok(a.yt.album(&id).await.map_err(fail)?)
}
async fn artist(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    ok(a.yt.artist(&id).await.map_err(fail)?)
}
#[derive(Deserialize)]
struct TokenQ {
    token: Option<String>,
}
async fn playlist(State(a): State<App>, Path(id): Path<String>, Query(q): Query<TokenQ>) -> ApiResult {
    match q.token {
        Some(t) => {
            let (songs, continuation) = a.yt.playlist_continuation(&t).await.map_err(fail)?;
            ok(json!({ "songs": songs, "continuation": continuation }))
        }
        None => ok(a.yt.playlist(&id).await.map_err(fail)?),
    }
}
async fn moods(State(a): State<App>) -> ApiResult {
    ok(a.yt.moods_and_genres().await.map_err(fail)?)
}

#[derive(Deserialize)]
struct NextQ {
    #[serde(rename = "videoId")]
    video_id: Option<String>,
    #[serde(rename = "playlistId")]
    playlist_id: Option<String>,
    params: Option<String>,
    continuation: Option<String>,
}
// a song's radio (or any watch endpoint) for autoplay and "play next"
async fn next(State(a): State<App>, Query(q): Query<NextQ>) -> ApiResult {
    let ep = match (&q.video_id, &q.playlist_id) {
        (Some(v), None) => WatchEndpoint::radio(v),
        _ => WatchEndpoint { video_id: q.video_id, playlist_id: q.playlist_id, params: q.params, index: None },
    };
    ok(a.yt.next(ep, q.continuation).await.map_err(fail)?)
}

#[derive(Deserialize)]
struct LyricsQ {
    #[serde(rename = "videoId")]
    video_id: String,
    title: String,
    artist: String,
    album: Option<String>,
    duration: Option<i64>,
    #[serde(rename = "browseId")]
    browse_id: Option<String>,
    providers: Option<String>,
}

fn lyrics_providers(requested: Option<&str>) -> Vec<LyricsProvider> {
    let Some(requested) = requested else {
        return LyricsProvider::DEFAULT_ORDER.to_vec();
    };
    if requested == "none" {
        return Vec::new();
    }

    let mut providers = Vec::new();
    for name in requested.split(',') {
        if let Some(provider) = LyricsProvider::from_str(name) {
            if !providers.contains(&provider) {
                providers.push(provider);
            }
        }
    }
    providers
}

async fn lyrics_handler(State(a): State<App>, Query(q): Query<LyricsQ>) -> ApiResult {
    let song = SongItem {
        id: q.video_id,
        title: q.title,
        artists: vec![mochy_core::youtube::models::ArtistRef { name: q.artist, id: None }],
        album: q.album.map(|name| mochy_core::youtube::models::AlbumRef { name, id: String::new() }),
        duration: q.duration,
        thumbnail: String::new(),
        explicit: false,
        music_video_type: None,
        source: None,
    };
    let query = LyricsQuery::from_song(&song, q.duration, q.browse_id);
    let providers = lyrics_providers(q.providers.as_deref());
    let out = a.lyrics.lyrics(query, &providers, false).await;
    ok(json!({ "lyrics": out.best }))
}

// the audio itself. youtube's links are tied to this server's address and carry headers a browser can't send, so the server relays them with range support for seeking
async fn stream(State(a): State<App>, Path(id): Path<String>, req_headers: HeaderMap) -> Response {
    let info = match a.yt.cached_stream(&id).await {
        Some(s) => s,
        None => match a.yt.stream(&id, true).await {
            Ok(s) => s,
            Err(e) => return (StatusCode::BAD_GATEWAY, e).into_response(),
        },
    };
    let mut up = a.yt.stream_http.get(&info.url);
    for (k, v) in &info.headers {
        up = up.header(k, v);
    }
    if let Some(r) = req_headers.get(header::RANGE) {
        up = up.header("Range", r.as_bytes());
    }
    let upstream = match up.send().await {
        Ok(r) => r,
        Err(e) => {
            a.yt.invalidate_stream(&id).await;
            return (StatusCode::BAD_GATEWAY, e.to_string()).into_response();
        }
    };
    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    if status.is_client_error() || status.is_server_error() {
        // an expired or refused link, so the next try asks youtube again
        a.yt.invalidate_stream(&id).await;
    }
    let h = |n: &str| upstream.headers().get(n).cloned();
    let mut builder = Response::builder()
        .status(status)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "private, max-age=3600")
        .header(header::CONTENT_TYPE, h("content-type").unwrap_or(HeaderValue::from_static("audio/mp4")));
    if let Some(v) = h("content-length") {
        builder = builder.header(header::CONTENT_LENGTH, v);
    }
    let content_range = h("content-range");
    if let Some(v) = &content_range {
        builder = builder.header(header::CONTENT_RANGE, v.clone());
    }
    let mut pos: Option<u64> = match status.as_u16() {
        200 => Some(0),
        206 => content_range
            .as_ref()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().strip_prefix("bytes "))
            .and_then(|v| v.split_once('-'))
            .and_then(|(s, _)| s.trim().parse().ok()),
        _ => None,
    };
    let patch = info.patched_init.clone();
    let body = upstream.bytes_stream().map(move |chunk| {
        chunk.map(|bytes| {
            let mut buf = bytes.to_vec();
            if let (Some(p), Some(cur)) = (&patch, pos) {
                // the same header fix the desktop app applies so the song's length isn't doubled
                let start = cur as usize;
                if start < p.len() {
                    let n = buf.len().min(p.len() - start);
                    buf[..n].copy_from_slice(&p[start..start + n]);
                }
            }
            if let Some(c) = pos.as_mut() {
                *c += buf.len() as u64;
            }
            axum::body::Bytes::from(buf)
        })
    });
    builder.body(Body::from_stream(body)).unwrap_or_else(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())
}

#[derive(Deserialize)]
struct ImgQ {
    u: String,
}
// covers go through the server so a browser never trips over referrer or hotlink rules, only youtube's own picture hosts are allowed
async fn img(State(a): State<App>, Query(q): Query<ImgQ>) -> Response {
    let Ok(url) = reqwest::Url::parse(&q.u) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let host = url.host_str().unwrap_or("");
    let allowed = ["googleusercontent.com", "ggpht.com", "ytimg.com", "ytimg.googleusercontent.com"];
    if url.scheme() != "https" || !allowed.iter().any(|d| host == *d || host.ends_with(&format!(".{d}"))) {
        return StatusCode::FORBIDDEN.into_response();
    }
    match a.yt.http.get(url).send().await {
        Ok(r) if r.status().is_success() => {
            let ct = r.headers().get(header::CONTENT_TYPE).cloned().unwrap_or(HeaderValue::from_static("image/jpeg"));
            match r.bytes().await {
                Ok(b) => Response::builder()
                    .header(header::CONTENT_TYPE, ct)
                    .header(header::CACHE_CONTROL, "public, max-age=604800, immutable")
                    .body(Body::from(b))
                    .unwrap(),
                Err(_) => StatusCode::BAD_GATEWAY.into_response(),
            }
        }

        Ok(r) => StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY).into_response(),
        Err(_) => StatusCode::BAD_GATEWAY.into_response(),
    }
}

// Windows and macOS always have a desktop; on Linux/BSD a GUI session exports DISPLAY (X11) or WAYLAND_DISPLAY, a headless server has neither
fn has_desktop_gui() -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        return true;
    }
    session_has_display(std::env::var_os("DISPLAY"), std::env::var_os("WAYLAND_DISPLAY"))
}

fn session_has_display(x11: Option<std::ffi::OsString>, wayland: Option<std::ffi::OsString>) -> bool {
    [x11, wayland].iter().flatten().any(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::{lyrics_providers, session_has_display};

    #[test]
    fn display_detection_needs_a_non_empty_display_var() {
        assert!(!session_has_display(None, None));
        assert!(!session_has_display(Some("".into()), None));
        assert!(session_has_display(Some(":0".into()), None));
        assert!(session_has_display(None, Some("wayland-0".into())));
    }

    use mochy_core::lyrics::models::LyricsProvider;

    #[test]
    fn lyrics_provider_filter_preserves_order_and_removes_duplicates() {
        assert_eq!(
            lyrics_providers(Some("LrcLib,BetterLyrics,LrcLib,unknown")),
            vec![LyricsProvider::LrcLib, LyricsProvider::BetterLyrics]
        );
    }

    #[test]
    fn lyrics_provider_filter_distinguishes_default_from_none() {
        assert_eq!(
            lyrics_providers(None),
            LyricsProvider::DEFAULT_ORDER.to_vec()
        );
        assert!(lyrics_providers(Some("none")).is_empty());
    }
}
