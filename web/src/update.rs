// self-update from github releases: the page asks GET /api/update, and when the visitor agrees POST /api/update/apply swaps this program for the new one and relaunches it

use crate::{fail, ApiResult, App};
use axum::{extract::State, http::{HeaderMap, StatusCode}, Json};
use mochy_core::updater::{self, Release};
use serde_json::{json, Value};
use std::sync::{atomic::{AtomicBool, Ordering}, Mutex};
use std::time::{Duration, Instant};

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
// github allows 60 unauthenticated calls an hour per address, so the answer is reused for a while
const CACHE: Duration = Duration::from_secs(600);

#[derive(Default)]
pub struct Updates {
    latest: Mutex<Option<(Instant, Option<Release>)>>,
    busy: AtomicBool,
}

// the newer release if there is one; a github hiccup counts as "no update" so the page never errors over it
async fn latest(a: &App) -> Option<Release> {
    let cached = a.update.latest.lock().unwrap().clone();
    if let Some((at, release)) = cached {
        if at.elapsed() < CACHE {
            return release;
        }
    }
    let release = updater::check(&a.yt.http, CURRENT, false).await.ok().flatten();
    *a.update.latest.lock().unwrap() = Some((Instant::now(), release.clone()));
    release
}

pub async fn check(State(a): State<App>) -> Json<Value> {
    let latest = latest(&a).await.map(|r| json!({ "version": r.version, "notes": r.notes, "page": r.page, "installable": r.asset_url.is_some() }));
    Json(json!({ "current": CURRENT, "latest": latest }))
}

pub async fn apply(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    // a custom header can't be sent by another website's form or fetch without a CORS preflight, so a random page can't trigger this
    if !headers.contains_key("x-requested-with") {
        return Err((StatusCode::FORBIDDEN, Json(json!({ "error": "Not allowed." }))));
    }
    if a.update.busy.swap(true, Ordering::SeqCst) {
        return Err(fail("An update is already running."));
    }
    match install(&a).await {
        Ok(version) => Ok(Json(json!({ "ok": true, "version": version }))),
        Err(e) => {
            a.update.busy.store(false, Ordering::SeqCst);
            Err(fail(e))
        }
    }
}

async fn install(a: &App) -> Result<String, String> {
    let release = latest(a).await.ok_or("Mochy is already up to date.")?;
    let prepared = updater::download(&a.yt.http, &release, |_| {}).await?;
    updater::install(&prepared)?;
    // the download is only needed until it's been copied in place (the mac installer moves it later, so it stays there)
    if !cfg!(target_os = "macos") {
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("mochy-update-{}", release.version)));
    }
    // the new copy is already starting and waits for the port, so close this one once the reply has reached the browser
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(800));
        std::process::exit(0);
    });
    Ok(release.version)
}
