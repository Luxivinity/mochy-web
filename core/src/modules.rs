// web and zip-packaged modules (docs/notes/modules.md in the phone repo), services or local archives providing songs, lyrics, metadata or shaders

use crate::link::cloud::zip_entries;
use crate::lyrics::models::{Lyrics, LyricsProvider};
use crate::lyrics::parser::LyricsParser;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const ASK_TIMEOUT: Duration = Duration::from_secs(10);

// a setting a module asks people for, every value goes along as a query parameter on each call
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Setting {
    pub key: String,
    pub label: String,
    // select, toggle or text
    pub kind: String,
    pub default: String,
    pub options: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Module {
    // web. or zip. plus the manifest's id, so a module can never stand in for a built in one
    pub id: String,
    pub base: String,
    pub name: String,
    pub version: String,
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    // what it does, search and stream for songs, lyrics, metadata, shader
    pub resources: Vec<String>,
    #[serde(default)]
    pub settings: Vec<Setting>,
    #[serde(default)]
    pub values: BTreeMap<String, String>,
    // optional per-resource endpoint overrides (for zip manifests with explicit URLs per resource)
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub endpoints: BTreeMap<String, String>,
    // extracted directory on disk for zip-packaged modules
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    // bundled .agsl shader path inside dir, when the zip supplies one
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader: Option<String>,
    pub enabled: bool,
    pub added_at: i64,
}

impl Module {
    pub fn plays_songs(&self) -> bool {
        (self.has_http_endpoint("search") || self.has_http_endpoint("stream"))
            && self.resources.iter().any(|r| r == "search" || r == "stream")
    }

    pub fn has_lyrics(&self) -> bool {
        self.has_http_endpoint("lyrics") && self.resources.iter().any(|r| r == "lyrics")
    }

    pub fn has_shader(&self) -> bool {
        self.shader.is_some()
    }

    fn has_http_endpoint(&self, resource: &str) -> bool {
        self.endpoints.get(resource).is_some_and(|u| is_http(u)) || is_http(&self.base)
    }

    // every setting's value (or its default), sent with each call
    fn params(&self) -> Vec<(String, String)> {
        self.settings.iter().map(|s| (s.key.clone(), self.values.get(&s.key).cloned().unwrap_or_else(|| s.default.clone()))).collect()
    }

    fn url(&self, resource: &str, path: &str) -> Option<String> {
        if let Some(ep) = self.endpoints.get(resource).filter(|u| is_http(u)) {
            if path == resource || path.is_empty() {
                return Some(ep.trim_end_matches('/').to_string());
            }
            let suffix = path.strip_prefix(&format!("{resource}/")).unwrap_or(path).trim_start_matches('/');
            return Some(format!("{}/{suffix}", ep.trim_end_matches('/')));
        }
        if is_http(&self.base) {
            return Some(format!("{}/{}", self.base.trim_end_matches('/'), path.trim_start_matches('/')));
        }
        None
    }
}

fn is_http(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

// the song mochy wants, as a module is asked about it
#[derive(Clone, Debug)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_secs: Option<i64>,
}

// a stream a module found, ready to download and play
#[derive(Clone, Debug)]
pub struct Found {
    pub url: String,
    pub module: String,
    pub format: String,
}

fn store_path(dir: &Path) -> PathBuf {
    dir.join("modules.json")
}

fn modules_dir(dir: &Path) -> PathBuf {
    dir.join("modules")
}

pub fn load(dir: &Path) -> Vec<Module> {
    std::fs::read_to_string(store_path(dir)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save(dir: &Path, modules: &[Module]) -> Result<(), String> {
    let json = serde_json::to_string_pretty(modules).map_err(|_| "Couldn't save the modules.".to_string())?;
    let tmp = store_path(dir).with_extension("json.tmp");
    std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, store_path(dir))).map_err(|_| "Couldn't save the modules.".to_string())
}

// cleans up extracted zip files when a module is removed or replaced
pub fn remove_files(module: &Module) {
    if let Some(dir) = &module.dir {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// a pasted link (manifest URL, service base, .zip URL) or a local .zip/.json file path, read into a module ready to add
pub async fn fetch(http: &reqwest::Client, data_dir: &Path, link: &str) -> Result<Module, String> {
    let trimmed = link.trim();
    if trimmed.is_empty() {
        return Err("Paste a module link or pick a .zip archive.".into());
    }
    let as_path = Path::new(trimmed);
    if !is_http(trimmed) && as_path.is_file() {
        return install_file(data_dir, as_path);
    }
    let link = trimmed.trim_end_matches('/');
    if !is_http(link) {
        return Err("That isn't a link. Paste an https:// URL or import a .zip file.".into());
    }
    let looks_zip = link.split('?').next().unwrap_or(link).to_ascii_lowercase().ends_with(".zip")
        || link.split('?').next().unwrap_or(link).to_ascii_lowercase().ends_with(".mochy");
    if looks_zip {
        let response = http.get(link).timeout(Duration::from_secs(30)).send().await.map_err(|_| "Couldn't download that module archive.".to_string())?;
        if !response.status().is_success() {
            return Err("That link didn't return a module archive.".into());
        }
        let bytes = response.bytes().await.map_err(|_| "Couldn't read that module archive.".to_string())?;
        return install_zip(data_dir, &bytes, Some(link));
    }
    let (manifest_url, base) = match link.strip_suffix("/manifest.json") {
        Some(base) => (link.to_string(), base.to_string()),
        None => (format!("{link}/manifest.json"), link.to_string()),
    };
    let response = http.get(&manifest_url).timeout(ASK_TIMEOUT).send().await.map_err(|_| "Couldn't reach that module. Check the link and your connection.".to_string())?;
    if !response.status().is_success() {
        return Err("That link doesn't have a module behind it.".into());
    }
    let bytes = response.bytes().await.map_err(|_| "Couldn't read that module.".to_string())?;
    if bytes.starts_with(b"PK\x03\x04") {
        return install_zip(data_dir, &bytes, Some(link));
    }
    let m: Value = serde_json::from_slice(&bytes).map_err(|_| "That link doesn't have a module manifest.".to_string())?;
    parse_manifest(&m, &base, None, None)
}

// installs a module from a local .zip/.mochy archive or standalone manifest.json
pub fn install_file(data_dir: &Path, path: &Path) -> Result<Module, String> {
    let bytes = std::fs::read(path).map_err(|_| "Couldn't read that file.".to_string())?;
    let label = path.file_name().and_then(|n| n.to_str());
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if bytes.starts_with(b"PK\x03\x04") || ext == "zip" || ext == "mochy" {
        return install_zip(data_dir, &bytes, label);
    }
    let m: Value = serde_json::from_slice(&bytes).map_err(|_| "That file isn't a valid module archive or manifest.json.".to_string())?;
    let base = manifest_base(&m).unwrap_or_default();
    parse_manifest(&m, &base, None, label)
}

// unpacks a .zip module archive into <data_dir>/modules/<id>/ and parses its manifest.json
pub fn install_zip(data_dir: &Path, zip_bytes: &[u8], source_label: Option<&str>) -> Result<Module, String> {
    let raw_entries = zip_entries(zip_bytes).ok_or("That file isn't a valid .zip archive (or it's too large).")?;
    // filter macOS resource forks, normalize slashes, and drop any unsafe zip-slip paths up front
    let mut entries: Vec<(String, Vec<u8>)> = raw_entries
        .into_iter()
        .map(|(name, data)| (name.replace('\\', "/"), data))
        .filter(|(name, _)| {
            !name.starts_with("__MACOSX/")
                && !name.ends_with("/.DS_Store")
                && name != ".DS_Store"
                && safe_join(Path::new("."), name).is_some()
        })
        .collect();
    if entries.is_empty() {
        return Err("That .zip archive is empty.".into());
    }
    // strip a single shared top-level folder (e.g. my-module/manifest.json -> manifest.json)
    if let Some(prefix) = common_root_prefix(&entries) {
        for (name, _) in &mut entries {
            if let Some(rest) = name.strip_prefix(&prefix) {
                *name = rest.to_string();
            }
        }
        entries.retain(|(name, _)| !name.is_empty());
    }
    let manifest_bytes = entries
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("manifest.json"))
        .map(|(_, data)| data.as_slice())
        .ok_or("This .zip archive has no manifest.json.")?;
    let m: Value = serde_json::from_slice(manifest_bytes).map_err(|_| "The manifest.json inside this .zip isn't valid JSON.".to_string())?;
    let raw_id = m
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("This module's manifest.json has no id.")?;
    let safe_id = sanitize_id(raw_id);
    let dest = modules_dir(data_dir).join(&safe_id);
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::create_dir_all(&dest).map_err(|_| "Couldn't create the module folder.".to_string())?;

    let mut extracted_files = Vec::new();
    for (rel, data) in &entries {
        let Some(target) = safe_join(&dest, rel) else { continue };
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::write(&target, data).is_ok() {
            extracted_files.push((rel.clone(), target));
        }
    }

    let bundled_shader = find_bundled_shader(&m, &dest, &extracted_files);
    let base = manifest_base(&m).unwrap_or_default();
    let module = match parse_manifest(&m, &base, Some(&dest), source_label.or(Some("zip"))) {
        Ok(mut module) => {
            module.dir = Some(dest.to_string_lossy().into_owned());
            if let Some(shader) = bundled_shader {
                module.shader = Some(shader.to_string_lossy().into_owned());
                if !module.resources.iter().any(|r| r == "shader") {
                    module.resources.push("shader".into());
                }
            }
            module
        }
        Err(err) => {
            let _ = std::fs::remove_dir_all(&dest);
            return Err(err);
        }
    };
    Ok(module)
}

fn common_root_prefix(entries: &[(String, Vec<u8>)]) -> Option<String> {
    let first = entries.first()?.0.split_once('/')?.0;
    if first.is_empty() {
        return None;
    }
    let prefix = format!("{first}/");
    entries.iter().all(|(n, _)| n.starts_with(&prefix)).then_some(prefix)
}

fn sanitize_id(id: &str) -> String {
    let clean: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' }).collect();
    if clean.is_empty() || clean == "." || clean == ".." {
        "module".into()
    } else {
        clean
    }
}

fn safe_join(base: &Path, rel: &str) -> Option<PathBuf> {
    let mut out = base.to_path_buf();
    for part in rel.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') || part.contains('\0') {
            return None;
        }
        out.push(part);
    }
    (out != base).then_some(out)
}

fn find_bundled_shader(m: &Value, dest: &Path, extracted: &[(String, PathBuf)]) -> Option<PathBuf> {
    let explicit = m
        .get("shader")
        .and_then(Value::as_str)
        .or_else(|| m.pointer("/look/shader").and_then(Value::as_str))
        .or_else(|| m.pointer("/background/shader").and_then(Value::as_str));
    if let Some(rel) = explicit {
        if let Some(p) = safe_join(dest, rel.trim_start_matches('/')) {
            if p.is_file() {
                return Some(p);
            }
        }
    }
    extracted
        .iter()
        .find(|(rel, _)| rel.to_ascii_lowercase().ends_with(".agsl"))
        .map(|(_, path)| path.clone())
}

fn manifest_base(m: &Value) -> Option<String> {
    for key in ["base", "baseUrl", "url", "api", "apiUrl", "endpoint", "server"] {
        if let Some(s) = m.get(key).and_then(Value::as_str).map(str::trim).filter(|s| is_http(s)) {
            return Some(s.trim_end_matches('/').to_string());
        }
    }
    None
}

fn parse_manifest(m: &Value, base: &str, extracted_dir: Option<&Path>, source_label: Option<&str>) -> Result<Module, String> {
    let text = |k: &str| m.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let mut endpoints = BTreeMap::new();
    if let Some(obj) = m.get("endpoints").and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(u) = v.as_str().map(str::trim).filter(|u| is_http(u)) {
                endpoints.insert(k.to_lowercase(), u.to_string());
            }
        }
    }
    let mut resources: Vec<String> = Vec::new();
    for r in m.get("resources").and_then(Value::as_array).into_iter().flatten() {
        if let Some(s) = r.as_str() {
            resources.push(s.to_lowercase());
        } else if let Some(name) = r.get("name").and_then(Value::as_str) {
            let lower = name.to_lowercase();
            if let Some(u) = r.get("url").or_else(|| r.get("endpoint")).and_then(Value::as_str).map(str::trim).filter(|u| is_http(u)) {
                endpoints.insert(lower.clone(), u.to_string());
            }
            resources.push(lower);
        }
    }
    let has_look = m.get("look").is_some_and(|l| l.as_object().is_some_and(|o| !o.is_empty()))
        || m.get("player").is_some()
        || m.get("players").is_some()
        || m.get("shader").is_some();
    let has_zip_shader = extracted_dir.is_some_and(|dir| {
        std::fs::read_dir(dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.path().extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("agsl")))
    }) || m.get("shader").is_some()
        || m.pointer("/look/shader").is_some();
    // a website's own install manifest has a name too, but nothing a music app can use
    let pwa = ["start_url", "display", "short_name", "icons"].iter().any(|k| m.get(*k).is_some());
    if pwa && resources.is_empty() && !has_look {
        return Err("That's a website, not a Mochy module.".into());
    }
    if resources.is_empty() && has_look && !has_zip_shader {
        return Err("This module only changes how the app looks, which the desktop app doesn't do.".into());
    }
    let raw_id = text("id").ok_or("This module's manifest has no id.")?;
    let name = text("name").unwrap_or_else(|| raw_id.clone());
    // a manifest that lists nothing is taken as a song source when it has an HTTP base, like the phone does
    if resources.is_empty() {
        if is_http(base) || !endpoints.is_empty() {
            resources = vec!["search".into(), "stream".into()];
        } else if has_zip_shader {
            resources = vec!["shader".into()];
        }
    }
    if !is_http(base) && endpoints.is_empty() && !has_zip_shader {
        return Err("This zip module's manifest has no base URL, endpoints, or shader.".into());
    }
    let settings = m
        .get("settings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let key = s.get("key")?.as_str()?.to_string();
            let options: Vec<String> = s
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|o| o.as_str().map(str::to_string).or_else(|| o.get("value").and_then(|v| v.as_str().map(str::to_string).or_else(|| Some(v.to_string())))))
                .collect();
            let default = s.get("default").map(|d| d.as_str().map(str::to_string).unwrap_or_else(|| d.to_string())).or_else(|| options.first().cloned()).unwrap_or_default();
            let kind = match s.get("type").and_then(Value::as_str).map(str::to_lowercase).as_deref() {
                Some("select" | "list" | "choice") => "select",
                Some("toggle" | "switch" | "bool" | "boolean") => "toggle",
                Some(_) => "text",
                None if !options.is_empty() => "select",
                None if default == "true" || default == "false" => "toggle",
                None => "text",
            };
            let label = s.get("label").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| key.clone());
            Some(Setting { key, label, kind: kind.into(), default, options })
        })
        .collect();
    let icon = text("icon").and_then(|i| {
        if is_http(&i) {
            Some(i)
        } else if let Some(dir) = extracted_dir {
            safe_join(dir, i.trim_start_matches('/')).filter(|p| p.is_file()).map(|p| p.to_string_lossy().into_owned())
        } else if is_http(base) {
            Some(format!("{}/{}", base.trim_end_matches('/'), i.trim_start_matches('/')))
        } else {
            None
        }
    });
    let prefix = if extracted_dir.is_some() { "zip" } else { "web" };
    let display_base = if !base.is_empty() {
        base.to_string()
    } else if let Some(label) = source_label {
        label.to_string()
    } else {
        "local archive".into()
    };
    Ok(Module {
        id: format!("{prefix}.{raw_id}"),
        base: display_base,
        name,
        version: text("version").unwrap_or_else(|| "1.0".into()),
        description: text("description").unwrap_or_default(),
        author: text("author"),
        icon,
        resources,
        settings,
        values: BTreeMap::new(),
        endpoints,
        dir: None,
        shader: None,
        enabled: true,
        added_at: chrono::Utc::now().timestamp_millis(),
    })
}

// asks a lyrics module about a song, timed lyrics come as lrc and plain ones as text
pub async fn lyrics(http: &reqwest::Client, module: &Module, track: &Track) -> Option<Lyrics> {
    let url = module.url("lyrics", "lyrics")?;
    let mut query = vec![("title".to_string(), track.title.clone()), ("artist".to_string(), track.artist.clone())];
    if let Some(a) = &track.album {
        query.push(("album".into(), a.clone()));
    }
    if let Some(d) = track.duration_secs {
        query.push(("duration".into(), d.to_string()));
    }
    query.extend(module.params());
    let response = http.get(url).query(&query).timeout(ASK_TIMEOUT).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body = response.text().await.ok()?;
    let (synced, plain) = match serde_json::from_str::<Value>(&body) {
        Ok(v) => {
            let pick = |keys: &[&str]| keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_string));
            (pick(&["syncedLyrics", "lrc"]), pick(&["plainLyrics", "lyrics"]))
        }
        Err(_) => (None, Some(body)),
    };
    let mut found = match (synced, plain) {
        (Some(lrc), _) => LyricsParser::parse(&lrc, LyricsProvider::Module),
        (None, Some(text)) => LyricsParser::parse(&text, LyricsProvider::Module).or_else(|| LyricsParser::plain(&text, LyricsProvider::Module)),
        _ => None,
    }?;
    if found.lines.is_empty() {
        return None;
    }
    found.provider_name = module.name.clone();
    Some(found)
}

// asks a song module for the same recording, a search, the closest match by name and length, then its stream
pub async fn find_stream(http: &reqwest::Client, module: &Module, track: &Track) -> Option<Found> {
    let search_url = module.url("search", "search")?;
    let q = format!("{} {}", track.artist, track.title);
    let mut query = vec![("q".to_string(), q)];
    query.extend(module.params());
    let found: Value = http.get(search_url).query(&query).timeout(ASK_TIMEOUT).send().await.ok()?.json().await.ok()?;
    let tracks = found.get("tracks").or_else(|| found.get("results")).and_then(Value::as_array)?;
    let wanted = norm(&track.title);
    let best = tracks.iter().filter_map(|t| {
        let title = norm(t.get("title")?.as_str()?);
        let artist = norm(t.get("artist").and_then(Value::as_str).unwrap_or(""));
        if !(title.contains(&wanted) || wanted.contains(&title)) {
            return None;
        }
        // a live take or a remix runs a different length, so the length has to agree too
        let length = t.get("duration").and_then(Value::as_f64);
        if let (Some(have), Some(want)) = (length, track.duration_secs) {
            if (have - want as f64).abs() > 4.0 {
                return None;
            }
        }
        let artist_ok = artist.is_empty() || norm(&track.artist).split(' ').any(|w| w.len() > 1 && artist.contains(w));
        artist_ok.then_some(t)
    }).next()?;
    let direct = best.get("streamURL").or_else(|| best.get("streamUrl")).and_then(Value::as_str).map(str::to_string);
    let (url, format) = match direct {
        Some(u) => (u, String::new()),
        None => {
            let id = best.get("id").map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))?;
            let stream_url = module.url("stream", &format!("stream/{id}"))?;
            let stream: Value = http.get(stream_url).query(&module.params()).timeout(ASK_TIMEOUT).send().await.ok()?.json().await.ok()?;
            if stream.get("encrypted").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            let format = stream.get("format").or_else(|| stream.get("codec")).and_then(Value::as_str).unwrap_or("").to_lowercase();
            // segmented streams need a player this app doesn't have yet
            if ["hls", "m3u8", "dash", "mpd"].iter().any(|f| format.contains(f)) {
                return None;
            }
            (stream.get("url")?.as_str()?.to_string(), format)
        }
    };
    Some(Found { url, module: module.name.clone(), format })
}

fn norm(s: &str) -> String {
    s.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = zip.len() as u32;
            let nb = name.as_bytes();
            zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            zip.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            zip.extend_from_slice(&(data.len() as u32).to_le_bytes());
            zip.extend_from_slice(&(data.len() as u32).to_le_bytes());
            zip.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(nb);
            zip.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(nb);
        }
        let cd_offset = zip.len() as u32;
        let cd_size = central.len() as u32;
        zip.extend_from_slice(&central);
        zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        zip.extend_from_slice(&[0, 0, 0, 0]);
        zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_offset.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip
    }

    #[test]
    fn manifests_turn_into_modules() {
        let m = serde_json::json!({ "id": "my-flac", "name": "My FLAC", "version": "1.2", "resources": ["search", "stream", "lyrics"], "settings": [{ "key": "quality", "options": ["LOSSLESS", "HIGH"] }] });
        let module = parse_manifest(&m, "https://example.com/api", None, None).unwrap();
        assert_eq!(module.id, "web.my-flac");
        assert!(module.plays_songs() && module.has_lyrics());
        assert_eq!(module.settings[0].kind, "select");
        assert_eq!(module.settings[0].default, "LOSSLESS");
    }

    #[test]
    fn websites_and_looks_are_turned_away() {
        let site = serde_json::json!({ "name": "Some site", "start_url": "/", "display": "standalone" });
        assert!(parse_manifest(&site, "https://x.y", None, None).is_err());
        let look = serde_json::json!({ "id": "pink", "name": "Pink", "look": { "accentColor": "#ff00aa" } });
        assert!(parse_manifest(&look, "https://x.y", None, None).is_err());
    }

    #[test]
    fn installs_zip_module_with_nested_root_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!("mochy-mod-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let manifest = serde_json::json!({
            "id": "demo-zip",
            "name": "Demo Zip",
            "version": "2.0",
            "base": "https://example.com/mod",
            "resources": ["search", "stream", "lyrics"],
            "icon": "icon.png"
        });
        let zip = make_stored_zip(&[
            ("demo-zip/manifest.json", manifest.to_string().as_bytes()),
            ("demo-zip/icon.png", b"png"),
            ("demo-zip/glow.agsl", b"half4 main(float2 p) { return half4(1.0); }"),
            ("../escape.txt", b"nope"),
        ]);
        let module = install_zip(&dir, &zip, Some("demo-zip.zip")).unwrap();
        assert_eq!(module.id, "zip.demo-zip");
        assert!(module.plays_songs() && module.has_lyrics() && module.has_shader());
        assert!(module.icon.as_deref().is_some_and(|p| Path::new(p).is_file()));
        assert!(!dir.join("escape.txt").exists());
        remove_files(&module);
        assert!(module.dir.as_deref().is_some_and(|p| !Path::new(p).exists()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
