// local songs from watched folders or imported directly by path, indexed in-place without copying, played straight from disk and streamed to paired devices

use crate::youtube::models::{AlbumRef, ArtistRef, SongItem};
use lofty::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use tokio::sync::RwLock;

pub const AUDIO: &[&str] = &["flac", "mp3", "m4a", "aac", "alac", "ogg", "oga", "opus", "wav", "aif", "aiff"];
const COVERS: &[&str] = &["cover.jpg", "cover.png", "folder.jpg", "folder.png", "front.jpg", "front.png", "album.jpg", "Cover.jpg", "Folder.jpg"];
const MAX_TRACKS: usize = 50_000;
// ignore tiny UI/notification blips during whole-OS discovery (explicit imports have no size floor)
const OS_SCAN_MIN_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalTrack {
    pub id: String,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: i64,
    pub track: Option<u32>,
    pub mime: String,
    pub format: String,
    pub bytes: u64,
    pub modified: u64,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub has_art: bool,
}

impl LocalTrack {
    pub fn song(&self) -> SongItem {
        SongItem {
            id: self.id.clone(),
            title: self.title.clone(),
            artists: if self.artist.is_empty() {
                Vec::new()
            } else {
                vec![ArtistRef { name: self.artist.clone(), id: None }]
            },
            album: if self.album.is_empty() {
                None
            } else {
                Some(AlbumRef { name: self.album.clone(), id: String::new() })
            },
            duration: (self.duration > 0).then_some(self.duration),
            thumbnail: format!("local-art:{}", self.id),
            explicit: false,
            music_video_type: None,
            source: Some("local".into()),
        }
    }

    // what a paired device is told about the file, its own fields first so an older app still reads it
    pub fn wire(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "bytes": self.bytes,
            "mime": self.mime,
            "local": true,
            "title": self.title,
            "artist": self.artist,
            "album": self.album,
            "duration": self.duration,
            "track": self.track,
            "format": self.format,
            "sampleRate": self.sample_rate,
            "bitDepth": self.bit_depth,
            "art": self.has_art,
            // the file's own name, so a phone that copies it keeps the same name
            "name": Path::new(&self.path).file_name().and_then(|n| n.to_str()),
        })
    }

    pub fn quality(&self) -> String {
        match (self.bit_depth, self.sample_rate) {
            (Some(b), Some(r)) => format!("{} · {}-bit {:.1} kHz", self.format, b, r as f64 / 1000.0),
            (_, Some(r)) => format!("{} · {:.1} kHz", self.format, r as f64 / 1000.0),
            _ => self.format.clone(),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct IndexFile {
    tracks: Vec<LocalTrack>,
}

pub struct LocalMusic {
    path: PathBuf,
    tracks: RwLock<HashMap<String, LocalTrack>>,
    scanning: tokio::sync::Mutex<()>,
}

// a stable id from the file's path, so a device that queued it yesterday still finds it
pub fn id_for(path: &Path) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in path.to_string_lossy().as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("pc{:016x}", hash)
}

pub fn is_audio_path(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|ext| AUDIO.contains(&ext.as_str()))
}

fn mime_of(ext: &str) -> &'static str {
    match ext {
        "flac" => "audio/flac",
        "mp3" => "audio/mpeg",
        "m4a" | "aac" | "alac" => "audio/mp4",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "aif" | "aiff" => "audio/aiff",
        _ => "application/octet-stream",
    }
}

fn format_of(ext: &str) -> &'static str {
    match ext {
        "flac" => "FLAC",
        "mp3" => "MP3",
        "m4a" | "alac" => "M4A",
        "aac" => "AAC",
        "ogg" | "oga" => "OGG",
        "opus" => "OPUS",
        "wav" => "WAV",
        "aif" | "aiff" => "AIFF",
        _ => "AUDIO",
    }
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 12 || out.len() >= MAX_TRACKS {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            walk(&path, out, depth + 1);
        } else if kind.is_file() && is_audio_path(&path) {
            out.push(path);
        }
    }
}

// directories skipped during whole-OS discovery so system/build/cache trees never slow down or pollute results
fn skip_os_dir(name: &str) -> bool {
    if name.starts_with('.') || name.starts_with('$') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "library"
            | "applications"
            | "system"
            | "private"
            | "cores"
            | "volumes"
            | "dev"
            | "proc"
            | "sys"
            | "run"
            | "tmp"
            | "var"
            | "usr"
            | "etc"
            | "bin"
            | "sbin"
            | "boot"
            | "lib"
            | "lib64"
            | "opt"
            | "srv"
            | "snap"
            | "flatpak"
            | "windows"
            | "program files"
            | "program files (x86)"
            | "programdata"
            | "appdata"
            | "system volume information"
            | "recovery"
            | "perflogs"
            | "node_modules"
            | "target"
            | "venv"
            | "pycache"
            | "__pycache__"
            | "deriveddata"
            | "pods"
            | "caches"
            | "cache"
            | "backups.backupdb"
            | "trash"
    )
}

fn os_scan_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = dirs::home_dir() {
            roots.push(home);
        }
        if let Ok(entries) = fs::read_dir("/Volumes") {
            for entry in entries.flatten() {
                let p = entry.path();
                // skip root symlink (Macintosh HD -> /) so we don't scan the system partition
                if fs::symlink_metadata(&p).ok().is_some_and(|m| m.file_type().is_dir()) {
                    roots.push(p);
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = dirs::home_dir() {
            roots.push(home);
        }
        for mount_base in ["/media", "/mnt", "/run/media"] {
            if let Ok(entries) = fs::read_dir(mount_base) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if fs::symlink_metadata(&p).ok().is_some_and(|m| m.file_type().is_dir()) {
                        roots.push(p);
                    }
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        for letter in b'A'..=b'Z' {
            let root = PathBuf::from(format!("{}:\\", letter as char));
            if root.is_dir() {
                roots.push(root);
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        if let Some(audio) = dirs::audio_dir() {
            roots.push(audio);
        } else if let Some(home) = dirs::home_dir() {
            roots.push(home);
        }
    }
    roots
}

fn walk_os(dir: &Path, out: &mut Vec<PathBuf>, visited: &mut HashSet<PathBuf>, depth: usize) {
    if depth > 10 || out.len() >= MAX_TRACKS {
        return;
    }
    let key = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited.insert(key) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            // skip app bundles on macOS (.app, .framework, .pkg, etc.) and system/build trees
            if skip_os_dir(&name_s) || name_s.ends_with(".app") || name_s.ends_with(".framework") || name_s.ends_with(".bundle") || name_s.ends_with(".photoslibrary") {
                continue;
            }
            walk_os(&path, out, visited, depth + 1);
        } else if kind.is_file() && is_audio_path(&path) {
            if let Ok(meta) = entry.metadata() {
                if meta.len() >= OS_SCAN_MIN_BYTES {
                    out.push(path);
                }
            }
        }
    }
}

// collapses discovered audio files into top-level music folders (e.g. ~/Music/Artist/Album/a.flac -> ~/Music) so the folder list stays tidy
fn summarize_folders(files: &[PathBuf], roots: &[PathBuf]) -> Vec<String> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for file in files {
        let Some(parent) = file.parent() else { continue };
        let picked = roots
            .iter()
            .find_map(|root| {
                let rel = parent.strip_prefix(root).ok()?;
                let first = rel.components().next()?;
                Some(root.join(first))
            })
            .unwrap_or_else(|| parent.to_path_buf());
        if seen.insert(picked.clone()) {
            dirs.push(picked);
        }
    }
    dirs.sort();
    // remove subdirectories already covered by an ancestor in the list
    let mut out: Vec<PathBuf> = Vec::new();
    for d in dirs {
        if !out.iter().any(|ancestor| d.starts_with(ancestor)) {
            out.push(d);
        }
    }
    out.into_iter().map(|p| p.to_string_lossy().into_owned()).collect()
}

fn read_track(path: &Path, bytes: u64, modified: u64) -> LocalTrack {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = path.parent().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut track = LocalTrack {
        id: id_for(path),
        path: path.to_string_lossy().into_owned(),
        title: stem.clone(),
        artist: String::new(),
        album: folder,
        duration: 0,
        track: None,
        mime: mime_of(&ext).to_string(),
        format: format_of(&ext).to_string(),
        bytes,
        modified,
        sample_rate: None,
        bit_depth: None,
        has_art: false,
    };
    if let Ok(tagged) = lofty::read_from_path(path) {
        let props = tagged.properties();
        track.duration = props.duration().as_secs() as i64;
        track.sample_rate = props.sample_rate();
        track.bit_depth = props.bit_depth();
        if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            if let Some(t) = tag.title().filter(|t| !t.trim().is_empty()) {
                track.title = t.trim().to_string();
            }
            if let Some(a) = tag.artist().filter(|a| !a.trim().is_empty()) {
                track.artist = a.trim().to_string();
            } else if let Some(a) = tag.get_string(ItemKey::AlbumArtist) {
                track.artist = a.trim().to_string();
            }
            if let Some(a) = tag.album().filter(|a| !a.trim().is_empty()) {
                track.album = a.trim().to_string();
            }
            track.track = tag.track();
            track.has_art = !tag.pictures().is_empty();
        }
    }
    // a file named artist dash title with no tags still reads well
    if track.artist.is_empty() {
        if let Some((a, t)) = stem.split_once(" - ") {
            track.artist = a.trim().to_string();
            if track.title == stem {
                track.title = t.trim().to_string();
            }
        }
    }
    if !track.has_art {
        track.has_art = folder_cover(path).is_some();
    }
    track
}

fn folder_cover(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    COVERS.iter().map(|n| dir.join(n)).find(|p| p.is_file())
}

fn index_paths(files: Vec<PathBuf>, known: &HashMap<String, LocalTrack>) -> HashMap<String, LocalTrack> {
    let mut out = HashMap::new();
    for file in files {
        let Ok(meta) = fs::metadata(&file) else { continue };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().ok().and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
        let id = id_for(&file);
        let track = match known.get(&id) {
            Some(t) if t.modified == modified && t.bytes == meta.len() => t.clone(),
            _ => read_track(&file, meta.len(), modified),
        };
        out.insert(id, track);
    }
    out
}

impl LocalMusic {
    pub fn new(data_dir: &Path) -> Arc<Self> {
        let path = data_dir.join("LocalIndex.json");
        let tracks = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<IndexFile>(&s).ok())
            .map(|f| f.tracks.into_iter().map(|t| (t.id.clone(), t)).collect())
            .unwrap_or_default();
        Arc::new(Self { path, tracks: RwLock::new(tracks), scanning: tokio::sync::Mutex::new(()) })
    }

    // walks watched folders and explicitly imported files in-place, reading tags only for files that are new or changed
    pub async fn rescan(&self, folders: Vec<String>, extra_files: Vec<String>) -> usize {
        let _guard = self.scanning.lock().await;
        let known: HashMap<String, LocalTrack> = self.tracks.read().await.clone();
        let scanned = tokio::task::spawn_blocking(move || {
            let mut files = Vec::new();
            for folder in &folders {
                walk(Path::new(folder), &mut files, 0);
            }
            for f in &extra_files {
                let p = PathBuf::from(f);
                if p.is_file() && is_audio_path(&p) {
                    files.push(p);
                }
            }
            index_paths(files, &known)
        })
        .await
        .unwrap_or_default();
        let count = scanned.len();
        let index = IndexFile { tracks: scanned.values().cloned().collect() };
        *self.tracks.write().await = scanned;
        if let Ok(json) = serde_json::to_string(&index) {
            let _ = fs::write(&self.path, json);
        }
        count
    }

    // scans user and external storage roots across the OS without copying files, returning discovered folders and total track count
    pub async fn scan_os(&self, existing_folders: Vec<String>, existing_files: Vec<String>) -> (Vec<String>, usize) {
        let _guard = self.scanning.lock().await;
        let known: HashMap<String, LocalTrack> = self.tracks.read().await.clone();
        let (discovered_folders, scanned) = tokio::task::spawn_blocking(move || {
            let roots = os_scan_roots();
            let mut visited = HashSet::new();
            let mut os_files = Vec::new();
            for root in &roots {
                walk_os(root, &mut os_files, &mut visited, 0);
            }
            let discovered = summarize_folders(&os_files, &roots);
            // keep tracks from any already-configured folders & individual files too
            for folder in &existing_folders {
                walk(Path::new(folder), &mut os_files, 0);
            }
            for f in &existing_files {
                let p = PathBuf::from(f);
                if p.is_file() && is_audio_path(&p) {
                    os_files.push(p);
                }
            }
            let tracks = index_paths(os_files, &known);
            (discovered, tracks)
        })
        .await
        .unwrap_or_default();
        let count = scanned.len();
        let index = IndexFile { tracks: scanned.values().cloned().collect() };
        *self.tracks.write().await = scanned;
        if let Ok(json) = serde_json::to_string(&index) {
            let _ = fs::write(&self.path, json);
        }
        (discovered_folders, count)
    }

    pub async fn get(&self, id: &str) -> Option<LocalTrack> {
        self.tracks.read().await.get(id).cloned()
    }

    // every track, by artist then album then track number, the way a folder of albums reads
    pub async fn all(&self) -> Vec<LocalTrack> {
        let mut list: Vec<LocalTrack> = self.tracks.read().await.values().cloned().collect();
        list.sort_by(|a, b| {
            (a.artist.to_lowercase(), a.album.to_lowercase(), a.track.unwrap_or(0), a.title.to_lowercase())
                .cmp(&(b.artist.to_lowercase(), b.album.to_lowercase(), b.track.unwrap_or(0), b.title.to_lowercase()))
        });
        list
    }

    pub async fn len(&self) -> usize {
        self.tracks.read().await.len()
    }

    // the embedded front cover, or the folder's cover image
    pub async fn art(&self, id: &str) -> Option<(Vec<u8>, String)> {
        let track = self.get(id).await?;
        tokio::task::spawn_blocking(move || {
            let path = Path::new(&track.path);
            if let Ok(tagged) = lofty::read_from_path(path) {
                for tag in tagged.tags() {
                    let pictures = tag.pictures();
                    let picked = pictures
                        .iter()
                        .find(|p| p.pic_type() == lofty::picture::PictureType::CoverFront)
                        .or_else(|| pictures.first());
                    if let Some(p) = picked {
                        let mime = p.mime_type().map(|m| m.as_str().to_string()).unwrap_or_else(|| "image/jpeg".into());
                        return Some((p.data().to_vec(), mime));
                    }
                }
            }
            let cover = folder_cover(path)?;
            let mime = if cover.extension().map(|e| e.eq_ignore_ascii_case("png")).unwrap_or(false) { "image/png" } else { "image/jpeg" };
            fs::read(&cover).ok().map(|b| (b, mime.to_string()))
        })
        .await
        .ok()
        .flatten()
    }

    // a .lrc beside the file, for synced lyrics that need no lookup
    pub async fn sidecar_lyrics(&self, id: &str) -> Option<String> {
        let track = self.get(id).await?;
        let lrc = Path::new(&track.path).with_extension("lrc");
        tokio::fs::read_to_string(lrc).await.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_stable_and_prefixed() {
        let a = id_for(Path::new("/Music/a.flac"));
        assert_eq!(a, id_for(Path::new("/Music/a.flac")));
        assert_ne!(a, id_for(Path::new("/Music/b.flac")));
        assert!(a.starts_with("pc") && a.len() == 18);
    }

    #[test]
    fn summarizes_discovered_folders_to_top_music_dirs() {
        let roots = vec![PathBuf::from("/Users/test")];
        let files = vec![
            PathBuf::from("/Users/test/Music/ArtistA/Album1/01.flac"),
            PathBuf::from("/Users/test/Music/ArtistB/02.mp3"),
            PathBuf::from("/Users/test/Downloads/track.m4a"),
        ];
        assert_eq!(summarize_folders(&files, &roots), vec!["/Users/test/Downloads", "/Users/test/Music"]);
    }
}
