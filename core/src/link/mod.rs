// mochy link speaks the android app's wi-fi protocol, so a phone and this computer can pair, steer each other, sync libraries and stream each other's song files

pub mod auth;
pub mod cloud;
pub mod follow;
pub mod http;
pub mod mdns;
pub mod snapshot;

use crate::library::{AppSettings, IncomingChanges, Library, LocalPlaylist, RemoteLibrary};
use crate::local::LocalMusic;
use crate::youtube::models::{AlbumRef, ArtistRef, SongItem};
use http::{Request, Response};
use mdns::{Mdns, Peer, PAIR_SERVICE, PHONE_SERVICE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex, RwLock};

pub const LINK_PORT: u16 = 47801;
pub const PAIR_PORT: u16 = 47802;
// 2 signs every call and pairs without sending the key, the same as the phone since 2026-11-12
pub const PROTOCOL: i64 = 2;
pub const KIND: &str = "desktop";
const MAX_DEVICES: usize = 10;
const MAX_WRONG_TRIES: u32 = 5;
// a device that hasn't said hello for this long is closed or gone
const LIVE_FOR_MS: i64 = 70_000;
const HEARTBEAT: Duration = Duration::from_secs(20);
// a phone on screen says hello every 20 seconds, so three minutes of silence while it answers ours means it can't get through
const UNREACHABLE_AFTER_MS: i64 = 180_000;
// a library is pulled again when the phone says it changed, but not more often than this
const MIN_SYNC_GAP_MS: i64 = 90_000;
// and at least this often while both are around
const AUTO_SYNC_GAP_MS: i64 = 15 * 60_000;
const CONTROLLER_QUIET_MS: i64 = 12_000;
// a device too old to say why it refused a call is only taken as unlinked after this many refusals over this long
const OLD_STRIKES: u32 = 3;
const OLD_STRIKE_SPAN_MS: i64 = 10 * 60_000;
// a phone is asked for its backup cloud this often while it's around, so a sign-in or a new timer there reaches this computer
const CLOUD_ASK_GAP_MS: i64 = 10 * 60_000;
// how many of its own uploads this computer keeps in the cloud, enough for a phone that's been away a while to catch up in order
const CLOUD_KEEP: usize = 30;

// a copy from a phone comes over this much at a time, and a piece that won't come is tried this many times while the phone is looked for again
const COPY_PIECE: u64 = 8 << 20;
const COPY_TRIES: usize = 6;

// what to do after a device turned a hello away
enum Turned {
    Retry,
    Unlinked,
    Elsewhere,
}

// a file name ending for what the phone said the song is, m4a when it didn't say
fn extension_for(mime: &str) -> &'static str {
    match mime.split(';').next().unwrap_or_default().trim() {
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/ogg" => "ogg",
        "audio/opus" => "opus",
        "audio/webm" => "webm",
        "audio/wav" | "audio/x-wav" => "wav",
        _ => "m4a",
    }
}

// one ranged answer written onto the end of a copy, a server that ignored the range sent the file from its start so what's already here is skipped
async fn write_piece(mut answer: reqwest::Response, file: &mut tokio::fs::File, at: &mut u64, total: &mut Option<u64>) -> Result<(), String> {
    let from_range = answer.headers().get("content-range").and_then(|v| v.to_str().ok()).and_then(|v| v.rsplit('/').next()).and_then(|t| t.parse::<u64>().ok());
    if total.is_none() {
        *total = from_range.or(answer.content_length());
    }
    let mut skip = if answer.status().as_u16() == 200 { *at } else { 0 };
    while let Ok(Some(bytes)) = answer.chunk().await {
        let drop_n = skip.min(bytes.len() as u64) as usize;
        skip -= drop_n as u64;
        let fresh = &bytes[drop_n..];
        file.write_all(fresh).await.map_err(|_| "Couldn't save the song. Check there's space on this computer.")?;
        *at += fresh.len() as u64;
    }
    Ok(())
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn yes() -> bool {
    true
}

// a device this computer is paired with, and the key is what both sides show on every call
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedDevice {
    pub id: String,
    pub name: String,
    pub key: String,
    pub kind: String,
    pub paired_at: i64,
    pub last_seen_at: i64,
    #[serde(default)]
    pub last_sync_at: i64,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: u16,
    // it may play, skip and change settings here, and this computer may do the same there
    #[serde(default = "yes")]
    pub remote_control: bool,
    // steering starts by itself as soon as the device turns up
    #[serde(default)]
    pub auto_control: bool,
    // it may stream this computer's song files
    #[serde(default = "yes")]
    pub stream_local: bool,
    // the two libraries are kept in step
    #[serde(default = "yes")]
    pub mirror_library: bool,
    // the last of this computer's changes it has heard
    #[serde(default)]
    pub pushed_seq: u64,
    // the newest of its plays already counted here
    #[serde(default)]
    pub events_mark: i64,
}

// the same device as the window sees it, without its key
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub paired_at: i64,
    pub last_seen_at: i64,
    pub last_sync_at: i64,
    pub host: Option<String>,
    pub live: bool,
    pub remote_control: bool,
    pub auto_control: bool,
    pub stream_local: bool,
    pub mirror_library: bool,
    pub file_count: usize,
    pub sync: Option<SyncStatus>,
    // what the device said about itself on its last hello, whether it lets this computer pull or stream
    pub they_mirror: Option<bool>,
    pub they_stream: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFile {
    pub song: SongItem,
    pub bytes: u64,
    pub mime: String,
    pub local: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkStore {
    #[serde(default)]
    device_id: String,
    #[serde(default)]
    devices: Vec<PairedDevice>,
    // what each paired device can stream here, from its last sync
    #[serde(default)]
    files: HashMap<String, Vec<RemoteFile>>,
}

#[derive(Clone, Debug)]
pub struct LiveDevice {
    pub id: String,
    pub host: String,
    pub port: u16,
    pub key: String,
    pub seen_at: i64,
    pub mirror: Option<bool>,
    pub stream: Option<bool>,
    pub rev: Option<i64>,
    pub lib: Option<String>,
    pub user: Option<String>,
    pub avatar: Option<String>,
}

impl LiveDevice {
    fn base(&self) -> String {
        base_url(&self.host, self.port)
    }
}

pub fn base_url(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("http://[{}]:{}", host, port)
    } else {
        format!("http://{}:{}", host, port)
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub phase: String,
    pub at: i64,
    pub message: Option<String>,
}

// what the window's player is doing as it last said, and the position runs on from read_at while it plays
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerMirror {
    pub song: Option<SongItem>,
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
    pub index: usize,
    #[serde(default)]
    pub up_next: Vec<SongItem>,
    #[serde(default)]
    pub liked: bool,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub repeat: bool,
    // this computer's own volume, 0 to 1, so a steering phone's slider starts where it really is
    #[serde(default = "full_volume")]
    pub volume: f32,
    // the stream info cards for the song playing here, ready to show on a steering phone as they are
    #[serde(default)]
    pub stream: Option<Value>,
}

fn full_volume() -> f32 {
    1.0
}

// the backup cloud a phone handed over and how far this computer has got with it, kept in Cloud.json
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CloudState {
    #[serde(default)]
    account: Option<cloud::CloudAccount>,
    // the last of this computer's changes already uploaded, and a sum of its playlists then
    #[serde(default)]
    head: u64,
    #[serde(default)]
    lists: String,
    #[serde(default)]
    upload_checked_at: i64,
    #[serde(default)]
    fetch_checked_at: i64,
    // the newest of each phone's backups already taken in
    #[serde(default)]
    taken: HashMap<String, String>,
    #[serde(skip)]
    asked_at: HashMap<String, i64>,
}

// the device this computer steers, and what it last said it plays
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub reachable: bool,
    pub song: Option<SongItem>,
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
    pub liked: bool,
    pub up_next: Vec<(i64, SongItem)>,
    pub read_at: i64,
    pub shuffle: bool,
    // the phone's three modes, 0 is off, 1 the one song and 2 the whole queue
    pub repeat: i64,
    // the phone's media volume, 0 to 1, none from a phone too old to say
    pub volume: Option<f32>,
    // the stream info cards the phone worked out for its song, shown here as they came
    pub stream: Option<Value>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingView {
    pub code: String,
    pub name: String,
    pub address: Option<String>,
    pub port: u16,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkStateView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub port: u16,
    pub address: Option<String>,
    pub gateway: Option<String>,
    pub devices: Vec<DeviceView>,
    pub nearby: Vec<Peer>,
    pub pairing: Option<PairingView>,
    pub remote: Option<RemoteView>,
    pub controller: Option<String>,
    pub shared_files: usize,
    // the cloud this computer keeps in step through while a phone is away, and which phone set it up
    pub cloud: Option<String>,
}

struct Pairing {
    code: String,
    wrong: u32,
    port: u16,
    _server: http::Server,
}

// whoever hears the link's events, the link only knows their names and payloads
type EventSink = Box<dyn Fn(&str, Value) + Send + Sync>;

pub struct LinkHub {
    me: String,
    library: Arc<Library>,
    local: Arc<LocalMusic>,
    path: PathBuf,
    store: RwLock<LinkStore>,
    live: RwLock<HashMap<String, LiveDevice>>,
    server: Mutex<Option<http::Server>>,
    pairing: Mutex<Option<Pairing>>,
    mdns: Mdns,
    mirror: RwLock<(PlayerMirror, i64)>,
    window_open: AtomicBool,
    remote: RwLock<Option<RemoteView>>,
    watchers: AtomicI32,
    sync_status: RwLock<HashMap<String, SyncStatus>>,
    syncing: Mutex<HashSet<String>>,
    // devices that came back since the last heartbeat, synced at the next one
    returned: Mutex<HashSet<String>>,
    revision: AtomicI64,
    // when each paired device last called this computer, and whether "they can't reach us" was raised this run
    inbound: std::sync::Mutex<HashMap<String, i64>>,
    started_at: i64,
    unreachable_said: AtomicBool,
    controller: RwLock<Option<(String, i64)>>,
    // the steered device and the settings of this computer it last took, so only changes go after the first time
    followed: Mutex<Option<(String, serde_json::Map<String, Value>)>>,
    cloud: Mutex<CloudState>,
    // what the window says about the cloud, kept apart so drawing never waits on a slow upload
    cloud_label: std::sync::RwLock<Option<String>>,
    verifier: std::sync::Mutex<auth::Verifier>,
    // how far each device's clock runs ahead of this one's, learned when it turned a call away for the time
    skews: std::sync::Mutex<HashMap<String, i64>>,
    // turned away by a device too old to say why, how many times in a row and since when
    strikes: std::sync::Mutex<HashMap<String, (u32, i64)>>,
    // the device's library sum at its last good sync, to tell whether there's anything new to pull
    synced_lib: RwLock<HashMap<String, String>>,
    // last playlists fingerprint pushed to each paired device so cover/name edits sync promptly over LAN
    pushed_lists: RwLock<HashMap<String, String>>,
    // the device's monotonic revision at its last good sync (phone sends rev even when not mirror-pulling as a TV)
    synced_rev: RwLock<HashMap<String, i64>>,
    // the avatar stamp last downloaded per paired device
    synced_avatars: RwLock<HashMap<String, String>>,
    // a Mochy peer found directly on the Wi-Fi/hotspot default gateway when mDNS is unavailable
    gateway_peer: RwLock<Option<Peer>>,
    // single shared http client for LAN calls, cloud sync, and long song transfers (uses read_timeout + per-request timeouts)
    client: reqwest::Client,
    // where events go, the native app's ui, set once when the link starts
    events: OnceLock<EventSink>,
    // the app's own version, which the phone shows next to this computer's name
    app_version: OnceLock<&'static str>,
    name_cache: std::sync::RwLock<String>,
}

fn random_hex(bytes: usize) -> String {
    let mut out = String::new();
    while out.len() < bytes * 2 {
        out.push_str(&uuid::Uuid::new_v4().simple().to_string());
    }
    out.truncate(bytes * 2);
    out
}

fn new_code() -> String {
    let raw = u32::from_str_radix(&random_hex(4), 16).unwrap_or(0);
    (raw % 900_000 + 100_000).to_string()
}

const VIRTUAL_IFACE_PREFIXES: &[&str] = &[
    "utun", "tun", "tap", "ppp", "wg", "docker", "veth", "br-", "vmnet", "vboxnet", "bridge", "awdl", "llw", "anpi", "zt", "tailscale",
    "virbr", "podman", "cni-", "flannel", "waydroid",
];

// real LAN IPv4 addresses on non-virtual interfaces, excluding Tailscale CGNAT when a private LAN IP exists
pub fn lan_ipv4_addrs() -> Vec<std::net::Ipv4Addr> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else { return Vec::new() };
    let mut ranked: Vec<(u8, std::net::Ipv4Addr)> = ifaces
        .into_iter()
        .filter(|i| !i.is_loopback() && !VIRTUAL_IFACE_PREFIXES.iter().any(|v| i.name.starts_with(v)))
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V4(v4) => mdns::rank_ipv4(v4),
            _ => None,
        })
        .collect();
    ranked.sort();
    ranked.dedup();
    if ranked.iter().any(|(r, _)| *r <= 1) {
        ranked.retain(|(r, ip)| *r <= 2 && !mdns::is_cgnat_ipv4(*ip));
    }
    ranked.into_iter().map(|(_, ip)| ip).collect()
}

// parses Linux /proc/net/route for the best non-virtual default IPv4 gateway (mobile hotspot phone IP!)
#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_proc_net_route_gateway(route_table: &str) -> Option<std::net::Ipv4Addr> {
    let mut best: Option<(u8, std::net::Ipv4Addr)> = None;
    for line in route_table.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let (iface, dest, gw_hex, flags_hex) = (cols[0], cols[1], cols[2], cols[3]);
        if dest != "00000000" || VIRTUAL_IFACE_PREFIXES.iter().any(|v| iface.starts_with(v)) {
            continue;
        }
        let Ok(flags) = u32::from_str_radix(flags_hex, 16) else { continue };
        // RTF_UP (0x1) | RTF_GATEWAY (0x2)
        if flags & 0x3 != 0x3 {
            continue;
        }
        let Ok(raw) = u32::from_str_radix(gw_hex, 16) else { continue };
        if raw == 0 {
            continue;
        }
        let ip = std::net::Ipv4Addr::from(raw.to_ne_bytes());
        if let Some((rank, ip)) = mdns::rank_ipv4(ip) {
            if rank <= 1 && best.is_none_or(|b| (rank, ip) < b) {
                best = Some((rank, ip));
            }
        }
    }
    best.map(|(_, ip)| ip)
}

// the Wi-Fi / mobile hotspot router IP (on phone hotspot this is the phone itself)
pub fn gateway_address() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(table) = std::fs::read_to_string("/proc/net/route") {
            return parse_proc_net_route_gateway(&table).map(|ip| ip.to_string());
        }
    }
    None
}

// this computer's address on the wi-fi, for a network that hides devices from each other
pub fn local_address() -> Option<String> {
    lan_ipv4_addrs().into_iter().next().map(|ip| ip.to_string())
}

fn pref_get<'a>(root: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut cur = root;
    for &key in path {
        cur = cur.get(key)?;
    }
    Some(cur)
}

fn pref_set(settings: &mut AppSettings, path: &[&str], value: Value) {
    if !settings.prefs.is_object() {
        settings.prefs = json!({});
    }
    let mut cur = &mut settings.prefs;
    for &key in &path[..path.len().saturating_sub(1)] {
        if !cur.get(key).is_some_and(Value::is_object) {
            cur[key] = json!({});
        }
        cur = &mut cur[key];
    }
    if let Some(&last) = path.last() {
        cur[last] = value;
    }
}

fn effective_profile_name(settings: &AppSettings) -> String {
    let from_prefs = pref_get(&settings.prefs, &["profile", "name"])
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match from_prefs {
        Some(n) => n.to_string(),
        None => settings.profile_name.trim().to_string(),
    }
}

fn avatar_mime_from_bytes(bytes: &[u8]) -> (&'static str, &'static str) {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        ("image/png", "png")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        ("image/webp", "webp")
    } else {
        ("image/jpeg", "jpg")
    }
}

fn avatar_file_info(settings: &AppSettings) -> Option<(PathBuf, String)> {
    let raw = pref_get(&settings.prefs, &["profile", "avatarPath"])
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let path = PathBuf::from(raw);
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > 10 * 1024 * 1024 {
        return None;
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    Some((path, format!("{}:{}", meta.len(), mtime)))
}

const LINK_EQ_FREQS: [f32; 6] = [60.0, 230.0, 910.0, 3600.0, 7500.0, 14000.0];
const LINK_EQ_TYPES: [&str; 6] = ["LSC", "PK", "PK", "PK", "PK", "HSC"];
const LINK_EQ_PRESETS: &[(&str, &str, [f32; 6])] = &[
    ("flat", "Flat", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("bass", "Bass nya mendat mendut", [5.5, 3.0, 0.0, -0.5, 0.5, 1.0]),
    ("vocal", "Vocal", [-1.5, 0.5, 3.5, 4.0, 1.5, -0.5]),
    ("warm", "Warm", [3.0, 2.5, 0.5, -1.5, -2.0, -2.5]),
    ("bright", "Bright", [-1.0, 0.0, 1.0, 2.5, 4.0, 4.5]),
    ("vshape", "V-Shape", [4.5, 1.5, -2.5, -1.0, 2.5, 4.5]),
    ("late", "Late Night", [-3.5, 1.0, 2.0, 1.5, -1.0, -3.0]),
];

fn computer_name() -> String {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("scutil").args(["--get", "ComputerName"]).output() {
            let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if out.status.success() && !name.is_empty() {
                return name;
            }
        }
    }
    whoami::devicename()
        .ok()
        .filter(|n| !n.trim().is_empty())
        .or_else(|| whoami::hostname().ok())
        .unwrap_or_else(|| "Computer".into())
}

fn host_label(id: &str) -> String {
    format!("mochy-{}", id.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect::<String>())
}

// where a device loads this computer's covers from, each link signed for it since an image loader sends no headers of ours
pub struct ArtLinks {
    base: String,
    device: String,
    key: String,
}

impl ArtLinks {
    fn link(&self, art_id: &str) -> String {
        let path = format!("/art/{}", art_id);
        let signed = auth::signed_query(&self.device, &self.key, &path, now_ms() + auth::LINK_GOOD_FOR_MS);
        format!("{}{}?{}", self.base, path, signed)
    }
}

// a song as the phone hands it over, enough to show it and to find it on youtube
pub fn song_to_wire(song: &SongItem, art: Option<&ArtLinks>) -> Value {
    let thumbnail = if let Some(id) = song.thumbnail.strip_prefix("local-art:") {
        art.map(|a| Value::String(a.link(id))).unwrap_or(Value::Null)
    } else if song.thumbnail.is_empty() || song.thumbnail.starts_with("link-art:") {
        // a phone's own cover is only a marker here, and the phone shows its file's picture itself
        Value::Null
    } else {
        Value::String(song.thumbnail.clone())
    };
    json!({
        "id": song.id,
        "title": song.title,
        "duration": song.duration.unwrap_or(-1),
        "thumbnailUrl": thumbnail,
        "explicit": song.explicit,
        "artists": song.artists.iter().map(|a| json!({ "id": a.id, "name": a.name })).collect::<Vec<_>>(),
        "album": song.album.as_ref().map(|a| json!({ "id": a.id, "title": a.name })),
    })
}

pub fn song_from_wire(value: &Value) -> Option<SongItem> {
    let id = value.get("id")?.as_str()?.to_string();
    if id.is_empty() {
        return None;
    }
    let text = |v: Option<&Value>| v.and_then(|v| v.as_str()).filter(|s| !s.is_empty() && *s != "null").map(str::to_string);
    Some(SongItem {
        title: text(value.get("title")).unwrap_or_default(),
        artists: value
            .get("artists")
            .and_then(|a| a.as_array())
            .map(|list| {
                list.iter()
                    .map(|a| ArtistRef { name: text(a.get("name")).unwrap_or_default(), id: text(a.get("id")) })
                    .collect()
            })
            .unwrap_or_default(),
        album: value.get("album").and_then(|a| {
            Some(AlbumRef { name: text(a.get("title"))?, id: text(a.get("id")).unwrap_or_default() })
        }),
        duration: value.get("duration").and_then(|d| d.as_i64()).filter(|d| *d > 0),
        thumbnail: text(value.get("thumbnailUrl")).filter(|u| u.starts_with("http")).unwrap_or_default(),
        explicit: value.get("explicit").and_then(|e| e.as_bool()).unwrap_or(false),
        music_video_type: None,
        source: None,
        id,
    })
}

impl LinkHub {
    pub fn new(library: Arc<Library>, local: Arc<LocalMusic>) -> Arc<Self> {
        let path = library.data_dir().join("Link.json");
        let mut store: LinkStore = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if store.device_id.is_empty() {
            store.device_id = uuid::Uuid::new_v4().to_string();
            if let Ok(json) = serde_json::to_string_pretty(&store) {
                let _ = std::fs::write(&path, json);
            }
        }
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(4))
            .read_timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(4)
            .no_proxy()
            .build()
            .unwrap_or_default();
        let cloud_state: CloudState = std::fs::read_to_string(library.data_dir().join("Cloud.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let cloud_label = std::sync::RwLock::new(cloud_label_of(&cloud_state, &store.devices));
        Arc::new(Self {
            me: store.device_id.clone(),
            library,
            local,
            path,
            store: RwLock::new(store),
            live: RwLock::new(HashMap::new()),
            server: Mutex::new(None),
            pairing: Mutex::new(None),
            mdns: Mdns::new(),
            mirror: RwLock::new((PlayerMirror::default(), 0)),
            window_open: AtomicBool::new(false),
            remote: RwLock::new(None),
            watchers: AtomicI32::new(0),
            sync_status: RwLock::new(HashMap::new()),
            syncing: Mutex::new(HashSet::new()),
            revision: AtomicI64::new(now_ms()),
            inbound: std::sync::Mutex::new(HashMap::new()),
            started_at: now_ms(),
            unreachable_said: AtomicBool::new(false),
            controller: RwLock::new(None),
            followed: Mutex::new(None),
            cloud: Mutex::new(cloud_state),
            cloud_label,
            verifier: std::sync::Mutex::new(auth::Verifier::default()),
            skews: std::sync::Mutex::new(HashMap::new()),
            returned: Mutex::new(HashSet::new()),
            strikes: std::sync::Mutex::new(HashMap::new()),
            synced_lib: RwLock::new(HashMap::new()),
            pushed_lists: RwLock::new(HashMap::new()),
            synced_rev: RwLock::new(HashMap::new()),
            synced_avatars: RwLock::new(HashMap::new()),
            gateway_peer: RwLock::new(None),
            client,
            events: OnceLock::new(),
            app_version: OnceLock::new(),
            name_cache: std::sync::RwLock::new(computer_name()),
        })
    }

    pub fn id(&self) -> &str {
        &self.me
    }

    pub async fn name(&self) -> String {
        let custom = self.library.get_settings().await.device_name;
        if !custom.trim().is_empty() {
            return custom.trim().to_string();
        }
        self.name_cache.read().unwrap().clone()
    }

    fn emit(&self, event: &str, payload: Value) {
        if let Some(events) = self.events.get() {
            events(event, payload);
        }
    }

    fn changed(&self) {
        self.emit("link://changed", Value::Null);
    }

    // a line for the app's log file; eprintln goes nowhere in a windows gui build
    fn note(&self, line: impl Into<String>) {
        self.emit("link://log", Value::String(format!("[link] {}", line.into())));
    }

    // brings the link up, the server, the wi-fi watch, the hello loop and the remote's poll, and its events go to emit
    pub async fn start(self: &Arc<Self>, app_version: &'static str, emit: impl Fn(&str, Value) + Send + Sync + 'static) {
        let _ = self.app_version.set(app_version);
        let _ = self.events.set(Box::new(emit));
        let hub = self.clone();
        self.mdns.watch(PAIR_SERVICE, move || hub.changed());
        let hub = self.clone();
        self.mdns.watch(PHONE_SERVICE, move || hub.changed());
        self.ensure_server().await;
        self.refresh_advert().await;

        let hub = self.clone();
        tokio::spawn(async move {
            // a first look soon after launch, then on a steady beat
            tokio::time::sleep(Duration::from_secs(2)).await;
            loop {
                hub.heartbeat().await;
                tokio::time::sleep(HEARTBEAT).await;
            }
        });
        let hub = self.clone();
        tokio::spawn(async move {
            // a couple of minutes first, so a phone on this wi-fi has said hello and isn't looked for in the cloud
            tokio::time::sleep(Duration::from_secs(120)).await;
            loop {
                hub.cloud_tick().await;
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
        let hub = self.clone();
        tokio::spawn(async move {
            loop {
                let fast = hub.watchers.load(Ordering::Relaxed) > 0;
                if hub.remote.read().await.is_some() {
                    hub.poll_remote().await;
                }
                tokio::time::sleep(Duration::from_millis(if fast { 1000 } else { 5000 })).await;
            }
        });
    }

    pub fn window_shown(&self) {
        self.window_open.store(true, Ordering::Relaxed);
    }

    async fn save(&self) {
        let store = self.store.read().await;
        if let Ok(json) = serde_json::to_string_pretty(&*store) {
            let _ = tokio::fs::write(&self.path, json).await;
        }
    }

    async fn port(&self) -> u16 {
        self.server.lock().await.as_ref().map(|s| s.port).unwrap_or(0)
    }

    async fn ensure_server(self: &Arc<Self>) -> u16 {
        let mut slot = self.server.lock().await;
        if let Some(server) = slot.as_ref() {
            return server.port;
        }
        let hub = self.clone();
        let handler: http::Handler = Arc::new(move |req| {
            let hub = hub.clone();
            Box::pin(async move { hub.route(req).await })
        });
        match http::Server::start(LINK_PORT, handler).await {
            Ok(server) => {
                let port = server.port;
                if port != LINK_PORT {
                    self.note(format!("port {LINK_PORT} was unavailable, link server on {port} instead"));
                } else {
                    self.note(format!("link server listening on 0.0.0.0:{port}, lan address {:?}", local_address()));
                }
                *slot = Some(server);
                port
            }
            Err(e) => {
                self.note(format!("couldn't start the link server: {e}"));
                0
            }
        }
    }

    // the wi-fi advert is up while any device is paired, the same as the phone keeps its own
    async fn refresh_advert(&self) {
        let any = !self.store.read().await.devices.is_empty();
        let port = self.port().await;
        if any && port > 0 {
            let name = self.name().await;
            let addrs = lan_ipv4_addrs();
            self.mdns.advertise(
                PHONE_SERVICE,
                &format!("Mochy {}", name),
                &host_label(&self.me),
                port,
                &addrs,
                &[(mdns::ATTR_ID, &self.me), (mdns::ATTR_NAME, &name), (mdns::ATTR_KIND, KIND)],
            );
        } else {
            self.mdns.withdraw(PHONE_SERVICE);
        }
    }

    // state for the window

    pub async fn state(&self) -> LinkStateView {
        let now = now_ms();
        let store = self.store.read().await;
        let live = self.live.read().await;
        let sync = self.sync_status.read().await;
        let devices = store
            .devices
            .iter()
            .map(|d| {
                let l = live.get(&d.id).filter(|l| now - l.seen_at < LIVE_FOR_MS);
                DeviceView {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    kind: d.kind.clone(),
                    paired_at: d.paired_at,
                    last_seen_at: d.last_seen_at,
                    last_sync_at: d.last_sync_at,
                    host: l.map(|l| l.host.clone()).or_else(|| d.host.clone()),
                    live: l.is_some(),
                    remote_control: d.remote_control,
                    auto_control: d.auto_control,
                    stream_local: d.stream_local,
                    mirror_library: d.mirror_library,
                    file_count: store.files.get(&d.id).map(|f| f.len()).unwrap_or(0),
                    sync: sync.get(&d.id).cloned(),
                    they_mirror: l.and_then(|l| l.mirror),
                    they_stream: l.and_then(|l| l.stream),
                }
            })
            .collect();
        let paired: HashSet<&str> = store.devices.iter().map(|d| d.id.as_str()).collect();
        let mut nearby: Vec<Peer> = self
            .mdns
            .peers(PAIR_SERVICE)
            .into_iter()
            .filter(|p| p.id != self.me && !paired.contains(p.id.as_str()))
            .collect();
        if let Some(gw) = self.gateway_peer.read().await.clone() {
            if !gw.id.is_empty() && gw.id != self.me && !paired.contains(gw.id.as_str()) && !nearby.iter().any(|p| p.id == gw.id) {
                nearby.push(gw);
            }
        }
        let pairing = self.pairing.lock().await.as_ref().map(|p| (p.code.clone(), p.port));
        let name = self.name().await;
        let controller = self
            .controller
            .read()
            .await
            .as_ref()
            .filter(|(_, at)| now - at < CONTROLLER_QUIET_MS)
            .map(|(n, _)| n.clone());
        LinkStateView {
            id: self.me.clone(),
            name: name.clone(),
            kind: KIND.into(),
            port: self.port().await,
            address: local_address(),
            gateway: gateway_address(),
            devices,
            nearby,
            pairing: pairing.map(|(code, port)| PairingView { code, name, address: local_address(), port }),
            remote: self.remote.read().await.clone(),
            controller,
            shared_files: self.local.len().await,
            cloud: self.cloud_label.read().ok().and_then(|l| l.clone()),
        }
    }

    pub async fn files(&self, device_id: &str) -> Vec<RemoteFile> {
        self.store.read().await.files.get(device_id).cloned().unwrap_or_default()
    }

    pub async fn all_files(&self) -> Vec<(String, String, Vec<RemoteFile>)> {
        let store = self.store.read().await;
        store
            .devices
            .iter()
            .filter_map(|d| store.files.get(&d.id).map(|f| (d.id.clone(), d.name.clone(), f.clone())))
            .filter(|(_, _, f)| !f.is_empty())
            .collect()
    }

    // the player mirror

    pub async fn update_player(&self, mirror: PlayerMirror) {
        self.window_shown();
        *self.mirror.write().await = (mirror, now_ms());
    }

    async fn now_json(&self, art: Option<&ArtLinks>) -> Value {
        let (mirror, read_at) = self.mirror.read().await.clone();
        let moved = if mirror.playing { (now_ms() - read_at) as f64 / 1000.0 } else { 0.0 };
        let position = if mirror.duration > 0.0 { (mirror.position + moved).min(mirror.duration) } else { mirror.position + moved };
        let up_next: Vec<Value> = mirror
            .up_next
            .iter()
            .take(25)
            .enumerate()
            .map(|(i, s)| json!({ "index": mirror.index + 1 + i, "song": song_to_wire(s, art) }))
            .collect();
        let mut out = json!({
            "playing": mirror.playing,
            "position": (position.max(0.0) * 1000.0) as i64,
            "duration": (mirror.duration.max(0.0) * 1000.0) as i64,
            "index": mirror.index,
            "upNext": up_next,
            "liked": mirror.liked,
            "shuffle": mirror.shuffle,
            "repeat": if mirror.repeat { 1 } else { 0 },
            "volume": mirror.volume,
            "style": "FLAGSHIP",
            "styles": [],
        });
        if let Some(song) = &mirror.song {
            out["song"] = song_to_wire(song, art);
        }
        if let Some(stream) = &mirror.stream {
            out["stream"] = stream.clone();
        }
        out
    }

    // the server

    // the paired device that signed this call, none when the signature doesn't check out against any key
    async fn device_for(&self, req: &Request) -> Result<PairedDevice, auth::Refusal> {
        let store = self.store.read().await;
        let key_of = |id: &str| store.devices.iter().find(|d| d.id == id).map(|d| d.key.clone());
        let id = self.verifier.lock().map_err(|_| auth::Refusal::Signature)?.verify(req, key_of)?;
        store.devices.iter().find(|d| d.id == id).cloned().ok_or(auth::Refusal::Unknown)
    }

    // a call to a paired device signed with the key both sides worked out at pairing, on its clock, a post when there's a body
    fn signed(&self, client: &reqwest::Client, url: String, (id, key): (&str, &str), body: Option<&Value>) -> reqwest::RequestBuilder {
        let bytes = body.map(|b| serde_json::to_vec(b).unwrap_or_default());
        let method = if bytes.is_some() { "POST" } else { "GET" };
        let skew = self.skews.lock().ok().and_then(|s| s.get(id).copied()).unwrap_or(0);
        let header = auth::header(&self.me, key, method, &url, bytes.as_deref().unwrap_or_default(), skew);
        let request = match bytes {
            Some(b) => client.post(url).header("Content-Type", "application/json; charset=utf-8").body(b),
            None => client.get(url),
        };
        request.header(auth::HEADER, header)
    }

    async fn route(self: Arc<Self>, req: Request) -> Response {
        // a device still on the old protocol sends its key in a header, and it's told to update since unpairing made it forget this computer
        if req.header(auth::OLD_KEY_HEADER).is_some() {
            return Response::status(426, "update mochy on that device");
        }
        let device = match self.device_for(&req).await {
            Ok(device) => device,
            Err(refusal) => {
                let mut answer = Response::status(401, "not paired");
                answer.headers.push((auth::REFUSED_BY.into(), self.me.clone()));
                answer.headers.push((auth::REFUSED_FOR.into(), refusal.word().into()));
                answer.headers.push((auth::REFUSED_AT.into(), now_ms().to_string()));
                return answer;
            }
        };
        self.seen(&device.id).await;
        let path = req.path.clone();
        match path.as_str() {
            "/hello" => self.on_hello(&req, &device).await,
            "/avatar" => self.serve_avatar().await,
            "/library" => Response::status(404, "not here"),
            "/library.json" => {
                if !device.mirror_library {
                    return Response::status(403, "library sharing is off");
                }
                Response::json(&self.library.export().await)
            }
            "/files" => {
                if !device.stream_local || !self.library.get_settings().await.share_local_files {
                    return Response::json(&json!([]));
                }
                let list: Vec<Value> = self.local.all().await.iter().map(|t| t.wire()).collect();
                Response::json(&Value::Array(list))
            }
            p if p.starts_with("/file/") => {
                if !device.stream_local || !self.library.get_settings().await.share_local_files {
                    return Response::status(403, "streaming is off");
                }
                let id = &p["/file/".len()..];
                match self.local.get(id).await {
                    Some(track) => Response::ranged_file(req.header("range"), PathBuf::from(&track.path), track.bytes, &track.mime),
                    None => Response::status(404, "no such file"),
                }
            }
            p if p.starts_with("/art/") => match self.local.art(&p["/art/".len()..]).await {
                Some((bytes, mime)) => Response::bytes(bytes, &mime).with_header("Cache-Control", "max-age=86400"),
                None => Response::status(404, ""),
            },
            p if p.starts_with("/playlist-cover/") => match self.library.playlist_cover_bytes(&p["/playlist-cover/".len()..]).await {
                Some((bytes, mime)) => Response::bytes(bytes, mime).with_header("Cache-Control", "max-age=86400"),
                None => Response::status(404, ""),
            },
            "/changes" if req.method == "POST" => {
                if device.mirror_library {
                    self.apply_incoming(&req.json(), device.kind != KIND).await;
                }
                Response::ok()
            }
            "/unlink" if req.method == "POST" => {
                self.forget(&device.id).await;
                Response::ok()
            }
            _ => self.clone().controlled(&req, &device).await,
        }
    }

    async fn serve_avatar(&self) -> Response {
        let settings = self.library.get_settings().await;
        let Some((path, _)) = avatar_file_info(&settings) else {
            return Response::status(404, "no avatar");
        };
        let Ok(bytes) = tokio::fs::read(&path).await else {
            return Response::status(404, "no avatar");
        };
        let (mime, _) = avatar_mime_from_bytes(&bytes);
        Response::bytes(bytes, mime).with_header("Cache-Control", "no-store")
    }

    // a phone says where its own link server is, and this computer answers with what it is and what it allows
    async fn on_hello(&self, req: &Request, device: &PairedDevice) -> Response {
        let port = req.query.get("port").or_else(|| req.query.get("tvPort")).and_then(|p| p.parse::<u16>().ok()).filter(|p| *p > 0);
        if let Some(port) = port {
            self.mark_live(&device.id, &req.remote_host(), port, None).await;
        }
        let settings = self.library.get_settings().await;
        let avatar_stamp = avatar_file_info(&settings).map(|(_, stamp)| stamp).unwrap_or_default();
        Response::json(&json!({
            "id": self.me,
            "name": self.name().await,
            "kind": KIND,
            "user": effective_profile_name(&settings),
            "avatar": avatar_stamp,
            "protocol": PROTOCOL,
            "dbVersion": 0,
            "appVersion": self.app_version.get().copied().unwrap_or_default(),
            "rev": self.revision.load(Ordering::Relaxed),
            "mirror": device.mirror_library,
            "stream": device.stream_local && settings.share_local_files,
            "port": self.port().await,
        }))
    }

    // what a paired device may ask of the player here, what's on, play this, line that up, skip, and the settings it may change
    async fn controlled(self: Arc<Self>, req: &Request, device: &PairedDevice) -> Response {
        if device.kind == "tv" {
            return Response::status(404, "");
        }
        if !device.remote_control {
            return Response::status(403, "remote control is off on this computer");
        }
        if !self.window_open.load(Ordering::Relaxed) {
            return Response::status(409, "mochy isn't open on this computer");
        }
        self.note_controller(&device.name).await;
        let body = req.json();
        let art = self.art_links(device).await;
        match req.path.as_str() {
            "/now" => Response::json(&self.now_json(art.as_ref()).await),
            "/play" => {
                let songs = self.songs_for(device, body.get("songs")).await;
                if songs.is_empty() {
                    return Response::status(400, "no songs");
                }
                let index = body.get("index").and_then(|v| v.as_u64()).unwrap_or(0).min(songs.len() as u64 - 1);
                self.emit(
                    "link://command",
                    json!({
                        "type": "play",
                        "songs": songs,
                        "index": index,
                        "position": body.get("position").and_then(|v| v.as_f64()).unwrap_or(0.0) / 1000.0,
                        "title": body.get("title"),
                        "from": device.name,
                    }),
                );
                Response::ok()
            }
            "/next" | "/queue" => {
                let songs = self.songs_for(device, body.get("songs")).await;
                self.emit("link://command", json!({ "type": &req.path[1..], "songs": songs, "from": device.name }));
                Response::ok()
            }
            "/jump" | "/remove" => {
                self.emit("link://command", json!({ "type": &req.path[1..], "index": body.get("index").and_then(|v| v.as_i64()).unwrap_or(-1) }));
                Response::ok()
            }
            "/control" => {
                let action = body.get("action").and_then(|v| v.as_str()).unwrap_or_default().to_string();
                if action == "sync" {
                    let hub = self.clone();
                    let id = device.id.clone();
                    tokio::spawn(async move {
                        let _ = hub.sync(&id).await;
                    });
                } else {
                    let position = body.get("position").and_then(|v| v.as_f64()).map(|ms| ms / 1000.0);
                    self.emit("link://command", json!({ "type": "control", "action": action, "position": position, "value": body.get("value") }));
                }
                Response::ok()
            }
            "/style" => Response::ok(),
            "/settings" => {
                // a controller's settings land here as a whole set, one key at a time from an older phone
                if req.method == "POST" {
                    match body.get("values").and_then(|v| v.as_object()) {
                        Some(values) => self.follow_controller(values).await,
                        None => {
                            let key = body.get("key").and_then(|v| v.as_str()).unwrap_or_default();
                            if !self.write_setting(key, body.get("value").cloned().unwrap_or(Value::Null)).await {
                                return Response::status(400, "unknown setting");
                            }
                        }
                    }
                }
                Response::json(&json!({ "settings": self.settings_json().await }))
            }
            _ => Response::status(404, ""),
        }
    }

    async fn art_links(&self, device: &PairedDevice) -> Option<ArtLinks> {
        let address = local_address()?;
        let port = self.port().await;
        Some(ArtLinks { base: base_url(&address, port), device: device.id.clone(), key: device.key.clone() })
    }

    // songs sent over the wire, with the ones that only live on that device marked as streaming from it
    async fn songs_for(&self, device: &PairedDevice, list: Option<&Value>) -> Vec<SongItem> {
        let files: HashSet<String> = self.files(&device.id).await.into_iter().map(|f| f.song.id).collect();
        list.and_then(|l| l.as_array())
            .map(|a| a.iter().filter_map(song_from_wire).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .map(|mut s| {
                if s.id.starts_with("LOCAL_") || (files.contains(&s.id) && s.id.len() != 11) {
                    s.source = Some(format!("link:{}", device.id));
                } else if s.id.starts_with("pc") && s.id.len() == 18 {
                    s.source = Some("local".into());
                    s.thumbnail = format!("local-art:{}", s.id);
                }
                s
            })
            .collect()
    }

    async fn note_controller(&self, name: &str) {
        let now = now_ms();
        let mut slot = self.controller.write().await;
        let fresh = slot.as_ref().map(|(n, at)| n != name || now - at > 5_000).unwrap_or(true);
        *slot = Some((name.to_string(), now));
        drop(slot);
        if fresh {
            self.emit("link://controller", json!({ "name": name }));
        }
    }

    async fn settings_json(&self) -> Value {
        let s = self.library.get_settings().await;
        let eq_enabled = pref_get(&s.prefs, &["audioLab", "eq", "enabled"]).and_then(Value::as_bool).unwrap_or(false);
        let eq_preset = pref_get(&s.prefs, &["audioLab", "eq", "presetId"]).and_then(Value::as_str).unwrap_or("flat");
        let mut eq_options: Vec<Value> = LINK_EQ_PRESETS
            .iter()
            .map(|(id, label, _)| json!({ "value": id, "label": label }))
            .collect();
        if !LINK_EQ_PRESETS.iter().any(|(id, _, _)| *id == eq_preset) {
            eq_options.push(json!({ "value": eq_preset, "label": "Custom" }));
        }
        let transition = pref_get(&s.prefs, &["playback", "transition"]).and_then(Value::as_str).unwrap_or("gapless");
        let crossfade_secs = pref_get(&s.prefs, &["playback", "crossfadeSecs"])
            .and_then(Value::as_f64)
            .unwrap_or(6.0)
            .clamp(1.0, 12.0);
        json!([
            { "key": "eqEnabled", "section": "Audio Lab", "title": "Equalizer", "type": "switch", "value": eq_enabled },
            { "key": "eqPreset", "section": "Audio Lab", "title": "Equalizer preset", "type": "choice", "value": eq_preset, "options": eq_options },
            { "key": "transition", "section": "Playback", "title": "Song transition", "type": "choice", "value": transition,
              "options": [{ "value": "gapless", "label": "Gapless" }, { "value": "crossfade", "label": "Crossfade" }] },
            { "key": "crossfadeSeconds", "section": "Playback", "title": "Crossfade length", "type": "seconds",
              "value": crossfade_secs, "min": 1.0, "max": 12.0, "step": 1.0 },
            { "key": "normalize", "section": "Playback", "title": "Even out loudness", "type": "switch", "value": s.normalize_volume },
            { "key": "audioQuality", "section": "YouTube", "title": "Audio quality", "type": "choice",
              "value": if s.high_quality_audio { "HIGH" } else { "LOW" },
              "options": [{ "value": "HIGH", "label": "High" }, { "value": "LOW", "label": "Data saver" }] },
            { "key": "lyricsBlur", "section": "Lyrics", "title": "Blur the far lines", "type": "switch", "value": s.lyrics_blur },
            { "key": "lyricsGlow", "section": "Lyrics", "title": "Glow on held notes", "type": "switch", "value": s.lyrics_glow },
            { "key": "animatedBackgrounds", "section": "Player", "title": "Moving backgrounds", "type": "switch", "value": s.animated_backgrounds },
            { "key": "playerBarStyle", "section": "Player", "title": "Player bar", "type": "choice", "value": s.player_bar_style,
              "options": [
                { "value": "auto", "label": "Fit the window" },
                { "value": "classic", "label": "Classic" },
                { "value": "compact", "label": "Compact" },
                { "value": "classicWithNav", "label": "Classic with tabs" },
                { "value": "compactWithNav", "label": "Compact with tabs" }
              ] },
        ])
    }

    // the controlling device's settings win here, and the window hears about it
    async fn follow_controller(&self, values: &serde_json::Map<String, Value>) {
        let mut s = self.library.get_settings().await;
        if !follow::apply(&mut s, values) {
            return;
        }
        let saved = self.library.update_settings(s).await;
        self.emit("settings://changed", serde_json::to_value(saved).unwrap_or(Value::Null));
    }

    async fn write_setting(&self, key: &str, value: Value) -> bool {
        let mut s: AppSettings = self.library.get_settings().await;
        if follow::apply_one(&mut s, key, &value) {
            let saved = self.library.update_settings(s).await;
            self.emit("settings://changed", serde_json::to_value(saved).unwrap_or(Value::Null));
            return true;
        }
        let flag = value.as_bool();
        let num = value.as_f64();
        let text = value.as_str().map(str::to_string);
        match (key, flag, num, text) {
            ("normalize", Some(v), _, _) => s.normalize_volume = v,
            ("lyricsBlur", Some(v), _, _) => s.lyrics_blur = v,
            ("lyricsGlow", Some(v), _, _) => s.lyrics_glow = v,
            ("animatedBackgrounds", Some(v), _, _) => s.animated_backgrounds = v,
            ("eqEnabled", Some(v), _, _) => pref_set(&mut s, &["audioLab", "eq", "enabled"], json!(v)),
            ("eqPreset", _, _, Some(v)) => {
                let Some((_, _, gains)) = LINK_EQ_PRESETS.iter().find(|(id, _, _)| *id == v) else {
                    return false;
                };
                let nodes: Vec<Value> = (0..6)
                    .map(|i| {
                        json!({
                            "id": format!("b{i}"),
                            "type": LINK_EQ_TYPES[i],
                            "freq": LINK_EQ_FREQS[i],
                            "gain": (gains[i] * 10.0).round() / 10.0,
                            "q": if i == 0 || i == 5 { 0.71 } else { 1.41 },
                            "enabled": true,
                        })
                    })
                    .collect();
                pref_set(&mut s, &["audioLab", "eq", "nodes"], Value::Array(nodes));
                pref_set(&mut s, &["audioLab", "eq", "presetId"], Value::String(v.clone()));
                if v != "flat" {
                    pref_set(&mut s, &["audioLab", "eq", "enabled"], json!(true));
                }
            }
            ("transition", _, _, Some(v)) if v == "gapless" || v == "crossfade" => {
                pref_set(&mut s, &["playback", "transition"], Value::String(v));
            }
            ("crossfadeSeconds", _, Some(v), _) => {
                let secs = v.clamp(1.0, 12.0).round();
                pref_set(&mut s, &["playback", "crossfadeSecs"], json!(secs));
                pref_set(&mut s, &["playback", "transition"], json!("crossfade"));
            }
            ("audioQuality", _, _, Some(v)) if v == "HIGH" || v == "LOW" => {
                s.high_quality_audio = v == "HIGH";
                s.audio_quality = if v == "HIGH" { "high" } else { "low" }.into();
            }
            ("playerBarStyle", _, _, Some(v)) if ["auto", "classic", "compact", "classicWithNav", "compactWithNav"].contains(&v.as_str()) => {
                s.player_bar_style = v
            }
            _ => return false,
        }
        let saved = self.library.update_settings(s).await;
        self.emit("settings://changed", serde_json::to_value(saved).unwrap_or(Value::Null));
        true
    }

    // phone_clock for an android device, whose play times are its wall clock
    async fn apply_incoming(&self, body: &Value, phone_clock: bool) {
        let rows = body.get("rows").and_then(|r| r.get("song")).and_then(|s| s.as_array()).cloned().unwrap_or_default();
        let mut artists: HashMap<String, String> = HashMap::new();
        for a in body.get("rows").and_then(|r| r.get("artist")).and_then(|s| s.as_array()).into_iter().flatten() {
            if let (Some(id), Some(name)) = (a.get("id").and_then(|v| v.as_str()), a.get("name").and_then(|v| v.as_str())) {
                artists.insert(id.into(), name.into());
            }
        }
        let mut song_artists: HashMap<String, Vec<ArtistRef>> = HashMap::new();
        for m in body.get("rows").and_then(|r| r.get("song_artist_map")).and_then(|s| s.as_array()).into_iter().flatten() {
            if let (Some(sid), Some(aid)) = (m.get("songId").and_then(|v| v.as_str()), m.get("artistId").and_then(|v| v.as_str())) {
                if let Some(name) = artists.get(aid) {
                    song_artists.entry(sid.into()).or_default().push(ArtistRef {
                        name: name.clone(),
                        id: (aid.starts_with("UC")).then(|| aid.to_string()),
                    });
                }
            }
        }
        let songs = rows
            .iter()
            .filter_map(|r| {
                let mut wire = json!({
                    "id": r.get("id"), "title": r.get("title"), "duration": r.get("duration"),
                    "thumbnailUrl": r.get("thumbnailUrl"), "explicit": r.get("explicit").and_then(|e| e.as_i64()).map(|e| e != 0),
                });
                if let (Some(aid), Some(name)) = (r.get("albumId").and_then(|v| v.as_str()), r.get("albumName").and_then(|v| v.as_str())) {
                    wire["album"] = json!({ "id": aid, "title": name });
                }
                let mut song = song_from_wire(&wire)?;
                song.artists = song_artists.remove(&song.id).unwrap_or_default();
                Some(song)
            })
            .collect();
        let ids = |key: &str| -> Vec<String> {
            body.get(key).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
        };
        let plays = body
            .get("plays")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|p| {
                        let at = p.get("timestamp")?.as_i64()?;
                        let at = if phone_clock { snapshot::phone_to_utc(at) } else { at };
                        Some((p.get("songId")?.as_str()?.to_string(), at, p.get("playTime").and_then(|v| v.as_i64()).unwrap_or(0)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.library.apply_changes(IncomingChanges { songs, plays, liked: ids("liked"), unliked: ids("unliked") }).await;
        self.revision.fetch_add(1, Ordering::Relaxed);
        self.emit("library://changed", Value::Null);
    }

    // devices

    async fn seen(&self, id: &str) {
        let now = now_ms();
        if let Ok(mut inbound) = self.inbound.lock() {
            inbound.insert(id.to_string(), now);
        }
        let mut store = self.store.write().await;
        if let Some(d) = store.devices.iter_mut().find(|d| d.id == id) {
            // written at most once a minute, a phone calls every few seconds while it's steering
            if now - d.last_seen_at < 60_000 {
                return;
            }
            d.last_seen_at = now;
        }
        drop(store);
        self.save().await;
    }

    async fn mark_live(&self, id: &str, host: &str, port: u16, hello: Option<&Value>) {
        let key = match self.store.read().await.devices.iter().find(|d| d.id == id) {
            Some(d) => d.key.clone(),
            None => return,
        };
        let was_around = self.live.read().await.get(id).map(|l| now_ms() - l.seen_at < LIVE_FOR_MS).unwrap_or(false);
        if !was_around {
            self.note(format!("{id} came around at {host}:{port}"));
        }
        let previous = self.live.read().await.get(id).cloned();
        let live = LiveDevice {
            id: id.to_string(),
            host: host.to_string(),
            port,
            key,
            seen_at: now_ms(),
            mirror: hello.and_then(|h| h.get("mirror")).and_then(|v| v.as_bool()).or(previous.as_ref().and_then(|p| p.mirror)),
            stream: hello.and_then(|h| h.get("stream")).and_then(|v| v.as_bool()).or(previous.as_ref().and_then(|p| p.stream)),
            rev: hello.and_then(|h| h.get("rev")).and_then(|v| v.as_i64()).or(previous.as_ref().and_then(|p| p.rev)),
            lib: hello.and_then(|h| h.get("lib")).and_then(|v| v.as_str()).map(str::to_string).or_else(|| previous.as_ref().and_then(|p| p.lib.clone())),
            user: hello
                .and_then(|h| h.get("user").or_else(|| h.get("userName")))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| previous.as_ref().and_then(|p| p.user.clone())),
            avatar: hello
                .and_then(|h| h.get("avatar"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| previous.and_then(|p| p.avatar)),
        };
        self.live.write().await.insert(id.to_string(), live);
        let mut moved = false;
        {
            let mut store = self.store.write().await;
            if let Some(d) = store.devices.iter_mut().find(|d| d.id == id) {
                if d.host.as_deref() != Some(host) || d.port != port {
                    d.host = Some(host.to_string());
                    d.port = port;
                    moved = true;
                }
            }
        }
        if moved {
            self.save().await;
        }
        if !was_around {
            // every time the device comes back, its library and this one's catch up at the next heartbeat
            self.returned.lock().await.insert(id.to_string());
            self.changed();
            self.on_arrival(id).await;
        }
    }

    // a device that just turned up is taken over when it asked for that and nothing else is steered
    async fn on_arrival(&self, id: &str) {
        if self.remote.read().await.is_some() {
            return;
        }
        let device = self.store.read().await.devices.iter().find(|d| d.id == id).cloned();
        if let Some(d) = device.filter(|d| d.auto_control && d.remote_control) {
            let _ = self.remote_start(&d.id).await;
            self.emit("link://toast", json!({ "message": format!("Controlling {}", d.name) }));
        }
    }

    pub async fn live_device(&self, id: &str) -> Option<LiveDevice> {
        self.live.read().await.get(id).filter(|l| now_ms() - l.seen_at < LIVE_FOR_MS).cloned()
    }

    pub async fn update_device(&self, id: &str, patch: Value) -> bool {
        let mut store = self.store.write().await;
        let Some(d) = store.devices.iter_mut().find(|d| d.id == id) else { return false };
        if let Some(v) = patch.get("remoteControl").and_then(|v| v.as_bool()) {
            d.remote_control = v;
            if !v {
                d.auto_control = false;
            }
        }
        if let Some(v) = patch.get("autoControl").and_then(|v| v.as_bool()) {
            d.auto_control = v && d.remote_control;
        }
        if let Some(v) = patch.get("streamLocal").and_then(|v| v.as_bool()) {
            d.stream_local = v;
        }
        if let Some(v) = patch.get("mirrorLibrary").and_then(|v| v.as_bool()) {
            d.mirror_library = v;
        }
        if let Some(v) = patch.get("name").and_then(|v| v.as_str()).filter(|v| !v.trim().is_empty()) {
            d.name = v.trim().to_string();
        }
        let steering_lost = !d.remote_control;
        let id = d.id.clone();
        drop(store);
        self.save().await;
        if steering_lost && self.remote.read().await.as_ref().map(|r| r.id == id).unwrap_or(false) {
            self.remote_stop().await;
        }
        self.changed();
        true
    }

    // a phone hears about it straight away, and this side forgets the device either way
    pub async fn unlink(&self, id: &str) {
        if let Some(live) = self.live_device(id).await {
            let _ = self.signed(&self.client, format!("{}/unlink", live.base()), (&live.id, &live.key), Some(&json!({}))).send().await;
        }
        self.forget(id).await;
    }

    async fn forget(&self, id: &str) {
        self.live.write().await.remove(id);
        {
            let mut store = self.store.write().await;
            store.devices.retain(|d| d.id != id);
            store.files.remove(id);
        }
        self.save().await;
        self.library.forget_device(id).await;
        self.drop_cloud_from(id).await;
        if self.remote.read().await.as_ref().map(|r| r.id == id).unwrap_or(false) {
            self.remote_stop().await;
        }
        self.refresh_advert().await;
        self.changed();
        self.emit("library://changed", Value::Null);
    }

    // pairing

    // while the pairing sheet is open, this computer waits on the wi-fi for someone who types the code it shows
    pub async fn open_pairing(self: &Arc<Self>) -> Result<PairingView, String> {
        let link_port = self.ensure_server().await;
        let mut slot = self.pairing.lock().await;
        if slot.is_none() {
            let hub = self.clone();
            let handler: http::Handler = Arc::new(move |req| {
                let hub = hub.clone();
                Box::pin(async move { hub.door(req).await })
            });
            let server = http::Server::start(PAIR_PORT, handler).await.map_err(|e| e.to_string())?;
            let port = server.port;
            let name = self.name().await;
            let addrs = lan_ipv4_addrs();
            self.mdns.advertise(
                PAIR_SERVICE,
                &format!("Mochy {}", name),
                &format!("{}-pair", host_label(&self.me)),
                port,
                &addrs,
                &[(mdns::ATTR_ID, &self.me), (mdns::ATTR_NAME, &name), (mdns::ATTR_KIND, KIND)],
            );
            *slot = Some(Pairing { code: new_code(), wrong: 0, port, _server: server });
            // on Android mobile hotspot, mDNS often stays quiet on the AP interface; probe the hotspot gateway automatically
            let hub = self.clone();
            tokio::spawn(async move {
                while hub.pairing.lock().await.is_some() {
                    let found = match gateway_address() {
                        Some(gw) => hub.peer_at(&format!("{gw}:{}", PAIR_PORT)).await.ok().filter(|p| !p.id.is_empty() && p.id != hub.me),
                        None => None,
                    };
                    let changed = {
                        let mut cur = hub.gateway_peer.write().await;
                        let diff = cur.as_ref().map(|p| (&p.id, &p.host, p.port)) != found.as_ref().map(|p| (&p.id, &p.host, p.port));
                        if diff {
                            *cur = found;
                        }
                        diff
                    };
                    if changed {
                        hub.changed();
                    }
                    tokio::time::sleep(Duration::from_millis(2200)).await;
                }
            });
        }
        let pairing = slot.as_ref().unwrap();
        let _ = link_port;
        let view = PairingView { code: pairing.code.clone(), name: self.name().await, address: local_address(), port: pairing.port };
        drop(slot);
        self.changed();
        Ok(view)
    }

    pub async fn close_pairing(&self) {
        let had = self.pairing.lock().await.take().is_some();
        *self.gateway_peer.write().await = None;
        self.mdns.withdraw(PAIR_SERVICE);
        if had {
            self.changed();
        }
    }

    async fn door(self: Arc<Self>, req: Request) -> Response {
        match (req.method.as_str(), req.path.as_str()) {
            (_, "/pair/hello") => Response::json(&json!({
                "id": self.me, "name": self.name().await, "kind": KIND, "protocol": PROTOCOL,
            })),
            ("POST", "/pair") => self.on_pair(&req).await,
            _ => Response::status(404, ""),
        }
    }

    async fn on_pair(self: &Arc<Self>, req: &Request) -> Response {
        let body = req.json();
        let given = body.get("code").and_then(|v| v.as_str()).unwrap_or_default().trim().to_string();
        let code = {
            let mut slot = self.pairing.lock().await;
            let Some(pairing) = slot.as_mut() else { return Response::status(409, "not pairing") };
            if !http::equal_secret(&given, &pairing.code) {
                // guessing is cut short, a few wrong codes and the screen shows a new one
                pairing.wrong += 1;
                if pairing.wrong >= MAX_WRONG_TRIES {
                    pairing.code = new_code();
                    pairing.wrong = 0;
                    drop(slot);
                    self.changed();
                }
                return Response::status(403, "wrong code");
            }
            pairing.code.clone()
        };
        let Some(id) = body.get("phoneId").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_string) else {
            return Response::status(400, "");
        };
        // a device on the old protocol sends the key itself instead of a public half, so it has to update first
        let Some(other_public) = body.get("pub").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else {
            return Response::status(426, "update mochy on the other device");
        };
        {
            let store = self.store.read().await;
            if store.devices.len() >= MAX_DEVICES && !store.devices.iter().any(|d| d.id == id) {
                return Response::status(409, "full");
            }
        }
        // the key is worked out from its public half, ours and the code, and ours goes back in the reply
        let Some((private, public)) = auth::new_key_pair() else { return Response::status(500, "") };
        let Some(key) = auth::shared_key(private, other_public, &code, &[&id, &self.me]) else {
            return Response::status(400, "");
        };
        let now = now_ms();
        let host = req.remote_host();
        let port = body.get("port").and_then(|v| v.as_u64()).map(|p| p as u16).filter(|p| *p > 0).unwrap_or(LINK_PORT);
        let kind = body.get("kind").and_then(|v| v.as_str()).filter(|k| !k.is_empty()).unwrap_or("phone").to_string();
        let name = body.get("phoneName").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("Phone").to_string();
        let user_hint = body
            .get("userName")
            .or_else(|| body.get("user"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let avatar_hint = body
            .get("avatar")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                body.get("hasAvatar")
                    .and_then(|v| v.as_bool())
                    .filter(|b| *b)
                    .map(|_| format!("pair-{now}"))
            });
        self.save_paired(PairedDevice {
            id: id.clone(),
            name: name.clone(),
            key,
            kind,
            paired_at: now,
            last_seen_at: now,
            last_sync_at: 0,
            host: Some(host.clone()),
            port,
            remote_control: true,
            auto_control: false,
            stream_local: true,
            mirror_library: true,
            pushed_seq: 0,
            events_mark: 0,
        })
        .await;
        let pair_hello = json!({
            "user": user_hint,
            "avatar": avatar_hint,
        });
        self.mark_live(&id, &host, port, Some(&pair_hello)).await;
        // a used code is never good twice
        if let Some(p) = self.pairing.lock().await.as_mut() {
            p.code = new_code();
            p.wrong = 0;
        }
        self.emit("link://paired", json!({ "id": id, "name": name }));
        self.spawn_initial_sync(id, true);
        Response::json(&json!({
            "tvId": self.me,
            "tvName": self.name().await,
            "kind": KIND,
            "port": self.port().await,
            "pub": public,
        }))
    }

    fn spawn_initial_sync(self: &Arc<Self>, id: String, wait_for_server: bool) {
        let hub = self.clone();
        tokio::spawn(async move {
            if wait_for_server {
                tokio::time::sleep(Duration::from_millis(400)).await;
                if hub.hello(&id).await.is_none() {
                    tokio::time::sleep(Duration::from_millis(800)).await;
                    let _ = hub.hello(&id).await;
                }
            } else {
                let _ = hub.hello(&id).await;
            }
            let res = hub.sync(&id).await;
            hub.emit(
                "link://synced",
                json!({
                    "id": id,
                    "ok": res.is_ok(),
                    "message": res.as_ref().ok(),
                    "error": res.as_ref().err(),
                }),
            );
        });
    }

    // pairing again keeps the switches set for it before
    async fn save_paired(&self, fresh: PairedDevice) {
        {
            let mut store = self.store.write().await;
            let merged = match store.devices.iter().find(|d| d.id == fresh.id) {
                Some(old) => PairedDevice {
                    remote_control: old.remote_control,
                    auto_control: old.auto_control,
                    stream_local: old.stream_local,
                    mirror_library: old.mirror_library,
                    pushed_seq: 0,
                    events_mark: old.events_mark,
                    last_sync_at: 0,
                    ..fresh
                },
                None => fresh,
            };
            store.devices.retain(|d| d.id != merged.id);
            store.devices.push(merged);
        }
        self.save().await;
        self.refresh_advert().await;
        self.changed();
    }

    // asks a device in pairing mode to take this computer, with the code its screen shows
    pub async fn pair(self: &Arc<Self>, peer_id: Option<String>, address: Option<String>, code: String) -> Result<DeviceView, String> {
        let peer = match (peer_id, address) {
            (Some(id), _) => {
                let gw_match = self.gateway_peer.read().await.as_ref().filter(|p| p.id == id).cloned();
                self.mdns
                    .find(PAIR_SERVICE, &id)
                    .or(gw_match)
                    .ok_or("That device stopped pairing. Open its pairing screen again.")?
            }
            (None, Some(address)) => self.peer_at(&address).await?,
            _ => return Err("Pick a device or type its address".into()),
        };
        if peer.kind == "tv" {
            return Err("A TV pairs with a phone. Pair this computer with your phone instead.".into());
        }
        let link_port = self.ensure_server().await;
        {
            let store = self.store.read().await;
            if store.devices.len() >= MAX_DEVICES && !store.devices.iter().any(|d| d.id == peer.id) {
                return Err("This computer already has 10 devices".into());
            }
        }
        // only this computer's public half goes over, and the key both sides use is worked out from the two halves and the code
        let (private, public) = auth::new_key_pair().ok_or("Couldn't get ready to pair. Try again.")?;
        let name = self.name().await;
        let settings = self.library.get_settings().await;
        let user = effective_profile_name(&settings);
        let avatar_stamp = avatar_file_info(&settings).map(|(_, stamp)| stamp);
        let response = self
            .client
            .post(format!("{}/pair", base_url(&peer.host, peer.port)))
            .json(&json!({
                "code": code.trim(),
                "phoneId": self.me,
                "phoneName": name,
                "kind": KIND,
                "userName": user,
                "hasAvatar": avatar_stamp.is_some(),
                "avatar": avatar_stamp.unwrap_or_default(),
                "port": link_port,
                "pub": public,
                "protocol": PROTOCOL,
            }))
            .send()
            .await
            .map_err(|_| format!("Couldn't reach {}", peer.name))?;
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        match status {
            200 => {}
            403 => return Err("That code didn't match. Check the other screen and try again.".into()),
            426 => return Err(format!("{} runs an older Mochy. Update it, then try the code again.", peer.name)),
            409 if text == "full" => return Err(format!("{} already has all the devices it takes", peer.name)),
            _ => return Err(format!("Couldn't pair with {}", peer.name)),
        }
        let reply: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let now = now_ms();
        let id = reply.get("tvId").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or(&peer.id).to_string();
        let kind = reply.get("kind").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or(&peer.kind).to_string();
        let port = reply.get("port").and_then(|v| v.as_u64()).map(|p| p as u16).filter(|p| *p > 0).unwrap_or(LINK_PORT);
        // a device on the old protocol sends no public half back, so it has to update before it can pair
        let other_public = reply
            .get("pub")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("{} runs an older Mochy. Update it, then try the code again.", peer.name))?;
        let key = auth::shared_key(private, other_public, &code, &[&self.me, &id]).ok_or_else(|| format!("Couldn't pair with {}", peer.name))?;
        let device = PairedDevice {
            id: id.clone(),
            name: reply.get("tvName").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or(&peer.name).to_string(),
            key,
            kind,
            paired_at: now,
            last_seen_at: now,
            last_sync_at: 0,
            host: Some(peer.host.clone()),
            port,
            remote_control: true,
            auto_control: false,
            stream_local: true,
            mirror_library: true,
            pushed_seq: 0,
            events_mark: 0,
        };
        self.save_paired(device).await;
        self.mark_live(&id, &peer.host, port, None).await;
        self.spawn_initial_sync(id.clone(), false);
        self.state().await.devices.into_iter().find(|d| d.id == id).ok_or_else(|| "Paired, but lost track of it".to_string())
    }

    // a device on a wi-fi that hides devices from each other is asked directly at the address its pairing screen shows
    async fn peer_at(&self, address: &str) -> Result<Peer, String> {
        let address = address.trim().trim_start_matches("http://").trim_end_matches('/');
        let (host, port) = match address.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => (h.to_string(), p.parse::<u16>().map_err(|_| "That address doesn't look right")?),
            _ => (address.to_string(), PAIR_PORT),
        };
        let hello: Value = self
            .client
            .get(format!("{}/pair/hello", base_url(&host, port)))
            .send()
            .await
            .map_err(|_| format!("Nothing answered at {}", address))?
            .json()
            .await
            .map_err(|_| "That isn't a Mochy pairing screen".to_string())?;
        Ok(Peer {
            id: hello.get("id").and_then(|v| v.as_str()).unwrap_or_default().to_string(),
            name: hello.get("name").and_then(|v| v.as_str()).unwrap_or("Device").to_string(),
            host,
            port,
            kind: hello.get("kind").and_then(|v| v.as_str()).unwrap_or("phone").to_string(),
        })
    }

    // heartbeat

    async fn heartbeat(self: &Arc<Self>) {
        let ids: Vec<(String, String)> = self.store.read().await.devices.iter().map(|d| (d.id.clone(), d.kind.clone())).collect();
        for (id, kind) in ids {
            // a tv says hello to its phone, never the other way round
            if kind == "tv" {
                continue;
            }
            let hub = self.clone();
            tokio::spawn(async move {
                if let Some(hello) = hub.hello(&id).await {
                    hub.check_reachable(&id);
                    hub.maybe_sync(&id, &hello).await;
                    hub.ask_cloud(&id, &hello).await;
                }
            });
        }
    }

    // this computer reaches the device, but the device hasn't reached this computer in a while: on windows that's
    // nearly always the firewall turning its calls away, so the app is told once per run to check and repair it
    fn check_reachable(&self, id: &str) {
        let now = now_ms();
        if now - self.started_at < UNREACHABLE_AFTER_MS || self.unreachable_said.load(Ordering::Relaxed) {
            return;
        }
        let last_in = self.inbound.lock().ok().and_then(|m| m.get(id).copied()).unwrap_or(self.started_at);
        if now - last_in >= UNREACHABLE_AFTER_MS && !self.unreachable_said.swap(true, Ordering::Relaxed) {
            self.note(format!("{id} answers this computer but hasn't called it in {}s", (now - last_in) / 1000));
            self.emit("link://unreachable", json!({ "id": id, "port": LINK_PORT }));
        }
    }

    // true when the device answered, and if it moved to another address or never said where it was it's found by its id
    async fn hello(&self, id: &str) -> Option<Value> {
        let device = self.store.read().await.devices.iter().find(|d| d.id == id).cloned()?;
        let my_port = self.port().await;
        let port_hint = if device.port > 0 { device.port } else { LINK_PORT };
        let mut targets: Vec<(String, u16)> = Vec::new();
        if let Some(host) = &device.host {
            targets.push((host.clone(), port_hint));
        }
        if let Some(found) = self.mdns.find(PHONE_SERVICE, id) {
            if !targets.iter().any(|(h, p)| *h == found.host && *p == found.port) {
                targets.push((found.host, found.port));
            }
        }
        if let Some(gw) = gateway_address() {
            if !targets.iter().any(|(h, p)| *h == gw && *p == port_hint) {
                targets.push((gw, port_hint));
            }
        }
        for (host, port) in targets {
            let url = format!("{}/hello?port={}&kind={}", base_url(&host, port), my_port, KIND);
            // a clock found to be off is put right and asked once more straight away
            for _ in 0..2 {
                match self.signed(&self.client, url.clone(), (&device.id, &device.key), None).timeout(Duration::from_secs(6)).send().await {
                    Ok(r) if r.status().as_u16() == 200 => {
                        if let Ok(mut strikes) = self.strikes.lock() {
                            strikes.remove(id);
                        }
                        let hello: Value = r.json().await.unwrap_or(Value::Null);
                        self.mark_live(id, &host, port, Some(&hello)).await;
                        return Some(hello);
                    }
                    Ok(r) if r.status().as_u16() == 401 => match self.refused(&device, &r) {
                        Turned::Retry => continue,
                        Turned::Unlinked => {
                            self.forget(id).await;
                            self.emit("link://toast", json!({ "message": format!("{} unlinked this computer", device.name) }));
                            return None;
                        }
                        Turned::Elsewhere => break,
                    },
                    Ok(r) => {
                        self.note(format!("hello to {} at {host}:{port} answered {}", device.name, r.status()));
                        break;
                    }
                    Err(e) => {
                        self.note(format!("hello to {} at {host}:{port} failed: {e}", device.name));
                        break;
                    }
                }
            }
        }
        let was = self.live_device(id).await.is_some();
        if !was {
            // it already counted as away, nothing new to say
            return None;
        }
        self.changed();
        None
    }

    // what a 401 means, only the paired device itself saying it doesn't know this computer unpairs, anything else at that address is someone else or a passing problem
    fn refused(&self, device: &PairedDevice, answer: &reqwest::Response) -> Turned {
        let header = |name: &str| answer.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
        let Some(by) = header(auth::REFUSED_BY) else { return self.strike(&device.id) };
        if by != device.id {
            // the address now belongs to another device, so it's looked for by its id instead
            return Turned::Elsewhere;
        }
        match header(auth::REFUSED_FOR).as_deref() {
            Some("unknown") => Turned::Unlinked,
            Some("clock") => {
                let Some(there) = header(auth::REFUSED_AT).and_then(|t| t.parse::<i64>().ok()) else { return Turned::Elsewhere };
                if let Ok(mut skews) = self.skews.lock() {
                    skews.insert(device.id.clone(), there - now_ms());
                }
                Turned::Retry
            }
            _ => Turned::Elsewhere,
        }
    }

    // a device too old to say why it turned a call away only counts as unlinked after three in a row over ten minutes, never from one
    fn strike(&self, id: &str) -> Turned {
        let Ok(mut strikes) = self.strikes.lock() else { return Turned::Elsewhere };
        let now = now_ms();
        let (count, since) = strikes.entry(id.to_string()).or_insert((0, now));
        *count += 1;
        if *count >= OLD_STRIKES && now - *since >= OLD_STRIKE_SPAN_MS {
            strikes.remove(id);
            return Turned::Unlinked;
        }
        Turned::Elsewhere
    }

    // a like or a playlist edit comes over within a heartbeat, while plays alone wait for the longer gap
    async fn maybe_sync(&self, id: &str, hello: &Value) {
        let Some(device) = self.store.read().await.devices.iter().find(|d| d.id == id).cloned() else { return };
        if !device.mirror_library || hello.get("mirror").and_then(|v| v.as_bool()) == Some(false) {
            return;
        }
        let since = now_ms() - device.last_sync_at;
        let head = self.library.journal_head().await;
        let lib_changed = {
            let marks = self.synced_lib.read().await;
            let mark = marks.get(id).cloned();
            hello.get("lib").and_then(|v| v.as_str()).map(|l| Some(l.to_string()) != mark).unwrap_or(false)
        };
        let playlists_now = playlists_mark(&self.library.own_playlists().await);
        let lists_changed = self.pushed_lists.read().await.get(id).is_some_and(|prev| *prev != playlists_now);
        let rev_changed = {
            let marks = self.synced_rev.read().await;
            let mark = marks.get(id).copied();
            hello.get("rev").and_then(|v| v.as_i64()).map(|r| Some(r) != mark).unwrap_or(false)
        };
        let ours = head > device.pushed_seq || lists_changed;
        let came_back = self.returned.lock().await.remove(id);
        if came_back || device.last_sync_at == 0 || since > AUTO_SYNC_GAP_MS || ((lib_changed || rev_changed || ours) && since > MIN_SYNC_GAP_MS) {
            let _ = self.sync(id).await;
        }
    }

    // sync

    async fn set_status(&self, id: &str, phase: &str, message: Option<String>) {
        self.sync_status.write().await.insert(id.to_string(), SyncStatus { phase: phase.into(), at: now_ms(), message });
        self.changed();
    }

    // sends what happened here, then takes the device's library and its list of song files, as far as each side allows
    pub async fn sync(&self, id: &str) -> Result<String, String> {
        {
            let mut busy = self.syncing.lock().await;
            if !busy.insert(id.to_string()) {
                return Err("Already syncing".into());
            }
        }
        let result = self.sync_inner(id).await;
        self.syncing.lock().await.remove(id);
        match &result {
            Ok(summary) => {
                if let Some(live) = self.live_device(id).await {
                    if let Some(lib) = live.lib {
                        self.synced_lib.write().await.insert(id.to_string(), lib);
                    }
                    if let Some(rev) = live.rev {
                        self.synced_rev.write().await.insert(id.to_string(), rev);
                    }
                }
                self.set_status(id, "synced", (!summary.is_empty()).then(|| summary.clone())).await;
                self.emit("library://changed", Value::Null);
            }
            Err(e) => self.set_status(id, "failed", Some(e.clone())).await,
        }
        result
    }

    async fn sync_inner(&self, id: &str) -> Result<String, String> {
        let device = self.store.read().await.devices.iter().find(|d| d.id == id).cloned().ok_or("Not paired")?;
        let mut live = match self.live_device(id).await {
            Some(l) => l,
            None => {
                self.hello(id).await;
                self.live_device(id).await.ok_or_else(|| format!("{} isn't around", device.name))?
            }
        };
        if live.rev.is_none() && self.hello(id).await.is_some() {
            if let Some(refreshed) = self.live_device(id).await {
                live = refreshed;
            }
        }
        self.set_status(id, "syncing", None).await;
        let base = live.base();
        let mut summary = Vec::new();
        self.sync_profile_from_peer(id, &base, &live.key, live.user.as_deref(), live.avatar.as_deref(), false).await;

        if device.mirror_library {
            // push first, so what was liked here is already there when its library comes back
            let (entries, songs, head) = self.library.journal_since(device.pushed_seq).await;
            let first = device.last_sync_at == 0;
            let extra = if first { self.library.all_liked().await } else { Vec::new() };
            let playlists = self.library.own_playlists().await;
            let list_mark = playlists_mark(&playlists);
            if !entries.is_empty() || !extra.is_empty() || !playlists.is_empty() {
                let body = snapshot::changes_body(&entries, &songs, &extra, &playlists, device.kind != KIND);
                let sent = self.signed(&self.client, format!("{}/changes", base), (&live.id, &live.key), Some(&body)).send().await;
                match sent {
                    Ok(r) if r.status().is_success() => {
                        self.pushed_lists.write().await.insert(id.to_string(), list_mark);
                        summary.push(format!("sent {} changes", entries.len() + extra.len()));
                    }
                    Ok(r) if r.status().as_u16() == 403 => {}
                    _ => return Err(format!("Couldn't send changes to {}", device.name)),
                }
            }
            self.with_device(id, |d| d.pushed_seq = head).await;

            // a first sync brings a year of plays over for the stats, later ones only what's new
            let window = if first { 365 } else { 120 };
            let events_since = device.events_mark.max(now_ms() - window * 86_400_000);
            let remote = if device.kind == KIND {
                let r = self.signed(&self.client, format!("{}/library.json", base), (&live.id, &live.key), None).timeout(Duration::from_secs(180)).send().await.map_err(|e| e.to_string())?;
                if r.status().as_u16() == 403 {
                    None
                } else {
                    let v: Value = r.json().await.map_err(|e| e.to_string())?;
                    Some(snapshot::read_json(&v, id))
                }
            } else {
                let r = self.signed(&self.client, format!("{}/library", base), (&live.id, &live.key), None).timeout(Duration::from_secs(180)).send().await.map_err(|e| e.to_string())?;
                if r.status().as_u16() == 403 {
                    None
                } else if !r.status().is_success() {
                    return Err(format!("{} didn't send its library ({})", device.name, r.status().as_u16()));
                } else {
                    let gz = r.bytes().await.map_err(|e| e.to_string())?;
                    let temp = self.library.data_dir().join(format!("link-{}.db", now_ms()));
                    let device_id = id.to_string();
                    let read = tokio::task::spawn_blocking(move || {
                        let raw = snapshot::gunzip(&gz).map_err(|e| e.to_string())?;
                        std::fs::write(&temp, raw).map_err(|e| e.to_string())?;
                        let out = snapshot::read(&temp, &device_id, events_since).map_err(|e| e.to_string());
                        let _ = std::fs::remove_file(&temp);
                        out
                    })
                    .await
                    .map_err(|e| e.to_string())??;
                    Some(read)
                }
            };
            if let Some(mut remote) = remote {
                // fetch any phone-local custom playlist cover images over LAN so they stay cached offline too
                for pl in &mut remote.playlists {
                    if pl.cover_bytes.is_none() && pl.cover.as_deref().is_some_and(|c| c.starts_with("link-playlist-art:")) {
                        for ep in [format!("/playlist-cover/{}", pl.id), format!("/cover/playlist/{}", pl.id)] {
                            if let Ok(resp) = self.signed(&self.client, format!("{}{}", base, ep), (&live.id, &live.key), None).send().await {
                                if resp.status().is_success() {
                                    if let Ok(bytes) = resp.bytes().await {
                                        if !bytes.is_empty() && bytes.len() <= 2 * 1024 * 1024 {
                                            pl.cover_bytes = Some(bytes.to_vec());
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                let (songs, liked, lists) = self.take_library(&device, remote).await;
                summary.push(format!("{} likes, {} playlists", liked, lists));
                self.pull_files(id, &base, &live.key, Some(&songs)).await;
            } else {
                self.pull_files(id, &base, &live.key, None).await;
            }
        } else {
            self.pull_files(id, &base, &live.key, None).await;
        }

        self.with_device(id, |d| d.last_sync_at = now_ms()).await;
        self.prune_journal().await;
        Ok(summary.join(", "))
    }

    // a phone's library folded into this one, over the wi-fi or out of its cloud backup, its plays counted only once
    async fn take_library(&self, device: &PairedDevice, mut remote: RemoteLibrary) -> (HashMap<String, SongItem>, usize, usize) {
        // the phone's copies of this computer's own playlists aren't brought back as if they were the phone's
        let echo = format!("pc:{}:", self.id());
        remote.playlists.retain(|p| !p.id.starts_with(&echo));
        // on the clock the device writes its own plays with, so the next read asks only for what came after it
        let newest = remote.events_mark.unwrap_or(device.events_mark);
        let songs = remote.songs.clone();
        let liked = remote.liked.len();
        let lists = remote.playlists.len();
        self.library.apply_remote(&device.id, &device.name, remote, device.last_sync_at).await;
        self.with_device(&device.id, |d| d.events_mark = d.events_mark.max(newest)).await;
        (songs, liked, lists)
    }

    async fn with_device(&self, id: &str, change: impl FnOnce(&mut PairedDevice)) {
        {
            let mut store = self.store.write().await;
            if let Some(d) = store.devices.iter_mut().find(|d| d.id == id) {
                change(d);
            }
        }
        self.save().await;
    }

    async fn prune_journal(&self) {
        let store = self.store.read().await;
        let lowest = store.devices.iter().filter(|d| d.mirror_library && d.kind != "tv").map(|d| d.pushed_seq).min();
        drop(store);
        // what hasn't gone up to the cloud yet stays too, while this computer uploads there
        let uploaded = {
            let state = self.cloud.lock().await;
            state.account.as_ref().filter(|a| a.auto).map(|_| state.head)
        };
        let lowest = match (lowest, uploaded) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if let Some(lowest) = lowest {
            self.library.prune_journal(lowest).await;
        }
    }

    // pulls the paired phone's username and profile photo so onboarding and Profiles reflect the phone profile
    pub async fn sync_profile_from_device(&self, id: &str) -> Result<(), String> {
        let device = self.store.read().await.devices.iter().find(|d| d.id == id).cloned().ok_or("Not paired")?;
        if self.live_device(id).await.and_then(|l| l.user).is_none() {
            self.hello(id).await;
        }
        let live = self.live_device(id).await.ok_or_else(|| format!("{} isn't around", device.name))?;
        self.sync_profile_from_peer(id, &live.base(), &live.key, live.user.as_deref(), live.avatar.as_deref(), true).await;
        Ok(())
    }

    async fn sync_profile_from_peer(&self, id: &str, base: &str, key: &str, user: Option<&str>, avatar_stamp: Option<&str>, force: bool) {
        let mut settings = self.library.get_settings().await;
        let mut changed = false;

        let stamp = avatar_stamp.map(str::trim).filter(|s| !s.is_empty());
        let cached_stamp = self.synced_avatars.read().await.get(id).cloned();
        let has_local_avatar = avatar_file_info(&settings).is_some();
        let should_fetch_avatar = stamp.is_some_and(|st| force || cached_stamp.as_deref() != Some(st) || !has_local_avatar);

        if should_fetch_avatar {
            if let Ok(r) = self.signed(&self.client, format!("{}/avatar", base), (id, key), None).send().await {
                if r.status().is_success() {
                    if let Ok(bytes) = r.bytes().await {
                        if !bytes.is_empty() && bytes.len() <= 10 * 1024 * 1024 {
                            let (_, ext) = avatar_mime_from_bytes(&bytes);
                            let dest = self.library.data_dir().join(format!("profile-avatar.{ext}"));
                            if tokio::fs::write(&dest, &bytes).await.is_ok() {
                                if let Some(st) = stamp {
                                    self.synced_avatars.write().await.insert(id.to_string(), st.to_string());
                                }
                                let dest_str = dest.to_string_lossy().into_owned();
                                let cur_avatar = pref_get(&settings.prefs, &["profile", "avatarPath"])
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .trim()
                                    .to_string();
                                let can_overwrite_avatar = force
                                    || cur_avatar.is_empty()
                                    || !PathBuf::from(&cur_avatar).exists()
                                    || pref_get(&settings.prefs, &["profile", "avatarSynced"]).and_then(Value::as_bool) == Some(true)
                                    || PathBuf::from(&cur_avatar)
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .is_some_and(|n| n.starts_with("profile-avatar."));
                                if can_overwrite_avatar && cur_avatar != dest_str {
                                    pref_set(&mut settings, &["profile", "avatarPath"], Value::String(dest_str));
                                    pref_set(&mut settings, &["profile", "avatarSynced"], json!(true));
                                    changed = true;
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some(u) = user.map(str::trim).filter(|s| !s.is_empty()) {
            let cur_name = effective_profile_name(&settings);
            let synced_from_same = pref_get(&settings.prefs, &["profile", "syncedFrom"]).and_then(Value::as_str) == Some(id);
            if pref_get(&settings.prefs, &["profile", "phoneName"]).and_then(Value::as_str) != Some(u) {
                pref_set(&mut settings, &["profile", "phoneName"], Value::String(u.to_string()));
                changed = true;
            }
            if force || cur_name.is_empty() || (synced_from_same && cur_name != u) {
                settings.profile_name = u.to_string();
                pref_set(&mut settings, &["profile", "name"], Value::String(u.to_string()));
                pref_set(&mut settings, &["profile", "syncedFrom"], Value::String(id.to_string()));
                changed = true;
            }
        }

        if changed {
            let saved = self.library.update_settings(settings).await;
            self.emit("settings://changed", serde_json::to_value(saved).unwrap_or(Value::Null));
        }
    }

    // the song files the device can hand over, named from its library when there is one
    async fn pull_files(&self, id: &str, base: &str, key: &str, songs: Option<&HashMap<String, SongItem>>) {
        let Ok(r) = self.signed(&self.client, format!("{}/files", base), (id, key), None).send().await else { return };
        let Ok(list) = r.json::<Vec<Value>>().await else { return };
        let known: HashMap<String, SongItem> = match songs {
            Some(s) => s.clone(),
            None => self.files(id).await.into_iter().map(|f| (f.song.id.clone(), f.song)).collect(),
        };
        let mut files = Vec::new();
        for f in list {
            let Some(fid) = f.get("id").and_then(|v| v.as_str()).map(str::to_string) else { continue };
            let mut song = known.get(&fid).cloned().unwrap_or_else(|| SongItem {
                id: fid.clone(),
                title: f.get("title").and_then(|v| v.as_str()).unwrap_or(&fid).to_string(),
                artists: f
                    .get("artist")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|a| vec![ArtistRef { name: a.to_string(), id: None }])
                    .unwrap_or_default(),
                album: f.get("album").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|a| AlbumRef { name: a.into(), id: String::new() }),
                duration: f.get("duration").and_then(|v| v.as_i64()).filter(|d| *d > 0),
                // a phone doesn't say whether a file has a cover, so its own song files are asked for one anyway
                thumbnail: if f.get("art").or_else(|| f.get("local")).and_then(|v| v.as_bool()).unwrap_or(false) { format!("link-art:{}:{}", id, fid) } else { String::new() },
                explicit: false,
                music_video_type: None,
                source: None,
            });
            song.source = Some(format!("link:{}", id));
            files.push(RemoteFile {
                song,
                bytes: f.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0),
                mime: f.get("mime").and_then(|v| v.as_str()).unwrap_or("audio/mp4").to_string(),
                local: f.get("local").and_then(|v| v.as_bool()).unwrap_or(false),
            });
        }
        self.store.write().await.files.insert(id.to_string(), files);
        self.save().await;
        self.changed();
    }

    // where the local proxy fetches a device's file or cover from, signed in the query the way a player's link is
    pub async fn file_url(&self, device_id: &str, path: &str) -> Option<String> {
        let live = self.live_device(device_id).await?;
        let signed = auth::signed_query(&self.me, &live.key, &http::percent_decode_path(path), now_ms() + auth::LINK_GOOD_FOR_MS);
        Some(format!("{}{}?{}", live.base(), path, signed))
    }

    // a signed link to a file on a device, and with look_again the device is said hello to first, so a phone that changed address or dropped off the wi-fi for a moment is found again
    pub async fn reach_file(&self, device_id: &str, path: &str, look_again: bool) -> Option<String> {
        if look_again || self.live_device(device_id).await.is_none() {
            self.hello(device_id).await;
        }
        self.file_url(device_id, path).await
    }

    // what the device said about one of its files when it last listed them, its size and format
    pub async fn file_of(&self, device_id: &str, song_id: &str) -> Option<RemoteFile> {
        self.store.read().await.files.get(device_id)?.iter().find(|f| f.song.id == song_id).cloned()
    }

    pub async fn device_name(&self, device_id: &str) -> Option<String> {
        self.store.read().await.devices.iter().find(|d| d.id == device_id).map(|d| d.name.clone())
    }

    // copies a song living on a paired phone into this computer's music folder, so it plays here with the phone away, and says what happened
    pub async fn save_file(&self, device_id: &str, song: &SongItem) -> Result<String, String> {
        let path = format!("/file/{}", song.id);
        let mut url = self.reach_file(device_id, &path, false).await.ok_or("The phone isn't around right now. Open Mochy there and try again.")?;
        let mut copy: Option<(tokio::fs::File, PathBuf, PathBuf)> = None;
        let mut at = 0u64;
        let mut total: Option<u64> = None;
        let mut misses = 0usize;
        loop {
            let asked = self.client.get(&url).header("Range", format!("bytes={}-{}", at, at + COPY_PIECE - 1)).timeout(Duration::from_secs(60)).send().await;
            let before = at;
            match asked {
                Ok(answer) if answer.status().is_success() => {
                    if copy.is_none() {
                        let mime = answer.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
                        copy = Some(self.start_copy(song, extension_for(&mime)).await?);
                    }
                    let Some((file, part, _)) = copy.as_mut() else { continue };
                    if let Err(e) = write_piece(answer, file, &mut at, &mut total).await {
                        let _ = tokio::fs::remove_file(&*part).await;
                        return Err(e);
                    }
                }
                // asked past the end of a file whose size never came, so it's all here
                Ok(answer) if answer.status().as_u16() == 416 && at > 0 => break,
                Ok(answer) if matches!(answer.status().as_u16(), 403 | 404) => {
                    if let Some((_, part, _)) = &copy {
                        let _ = tokio::fs::remove_file(part).await;
                    }
                    return Err("The phone wouldn't hand this song over. Check that sharing songs is on there.".into());
                }
                _ => {}
            }
            if total.is_some_and(|t| at >= t) {
                break;
            }
            misses = if at > before { 0 } else { misses + 1 };
            if misses > COPY_TRIES {
                if let Some((_, part, _)) = &copy {
                    let _ = tokio::fs::remove_file(part).await;
                }
                return Err("The copy kept dropping. Check both are on the same wi-fi and try again.".into());
            }
            if misses > 0 {
                tokio::time::sleep(Duration::from_millis(500 * misses as u64)).await;
                // the phone may have moved or slept for a moment, so it's found again and the copy carries on from the same byte
                if let Some(fresh) = self.reach_file(device_id, &path, misses >= 2).await {
                    url = fresh;
                }
            }
        }
        let Some((mut file, part, target)) = copy else { return Err("The phone sent an empty file.".into()) };
        file.flush().await.map_err(|_| "Couldn't save the song. Check there's space on this computer.")?;
        drop(file);
        tokio::fs::rename(&part, &target).await.map_err(|_| "Couldn't save the song. Check there's space on this computer.")?;
        let settings = self.library.get_settings().await;
        self.local.rescan(settings.shared_folders, settings.local_files).await;
        Ok(format!("Copied \u{201c}{}\u{201d} to this computer.", song.title))
    }

    // the music folder a copy goes into, made and shared the first time, and a free name in it with a part file beside it until the copy is whole
    async fn start_copy(&self, song: &SongItem, ext: &str) -> Result<(tokio::fs::File, PathBuf, PathBuf), String> {
        let mut settings = self.library.get_settings().await;
        let folder = match settings.shared_folders.first() {
            Some(first) => PathBuf::from(first),
            None => {
                let made = dirs::audio_dir().or_else(|| dirs::home_dir().map(|h| h.join("Music"))).ok_or("Couldn't find a music folder on this computer.")?.join("Mochy");
                settings.shared_folders.push(made.to_string_lossy().into_owned());
                self.library.update_settings(settings.clone()).await;
                made
            }
        };
        tokio::fs::create_dir_all(&folder).await.map_err(|_| "Couldn't make the music folder.")?;
        let stem: String = format!("{} - {}", song.artist_names(), song.title).chars().map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
        let mut target = folder.join(format!("{stem}.{ext}"));
        let mut n = 2;
        while target.exists() {
            target = folder.join(format!("{stem} ({n}).{ext}"));
            n += 1;
        }
        let part = target.with_extension(format!("{ext}.part"));
        let file = tokio::fs::File::create(&part).await.map_err(|_| "Couldn't save the song. Check there's space on this computer.")?;
        Ok((file, part, target))
    }

    pub fn stream_client(&self) -> &reqwest::Client {
        &self.client
    }

    // steering another device

    pub async fn remote_start(&self, id: &str) -> Result<RemoteView, String> {
        let device = self.store.read().await.devices.iter().find(|d| d.id == id).cloned().ok_or("Not paired")?;
        if device.kind == "tv" {
            return Err("A TV is steered from its phone".into());
        }
        let view = RemoteView {
            id: device.id.clone(),
            name: device.name.clone(),
            kind: device.kind.clone(),
            reachable: self.live_device(id).await.is_some(),
            song: None,
            playing: false,
            position: 0.0,
            duration: 0.0,
            liked: false,
            up_next: Vec::new(),
            read_at: now_ms(),
            shuffle: false,
            repeat: 0,
            volume: None,
            stream: None,
        };
        *self.remote.write().await = Some(view);
        *self.followed.lock().await = None;
        self.poll_remote().await;
        self.changed();
        self.remote.read().await.clone().ok_or_else(|| "stopped".into())
    }

    // moves what plays here onto a device from the same spot in the same song, and steers it from then on, one after the other so the queue never lands before the steering
    pub async fn hand_over(&self, id: &str, songs: Vec<SongItem>, index: usize, position: f64) -> Result<(), String> {
        self.remote_start(id).await?;
        if songs.is_empty() {
            return Ok(());
        }
        self.remote_play(songs, index, position, "play", None).await
    }

    // this computer's settings win on the device it steers, all of them the first time and then only what changed since it last took them
    pub async fn follow_settings(&self) {
        let Some(target) = self.remote.read().await.as_ref().filter(|r| r.reachable).map(|r| r.id.clone()) else { return };
        let now = follow::values(&self.library.get_settings().await);
        let mut landed = self.followed.lock().await;
        let send = match landed.as_ref().filter(|(id, _)| *id == target) {
            Some((_, before)) => follow::changed(&now, before),
            None => now.clone(),
        };
        if send.is_empty() {
            return;
        }
        // noted even when it didn't go, or an older phone that can't take a set would be asked every second, and coming back sends it all again
        let _ = self.remote_call("/settings", Some(json!({ "values": send }))).await;
        *landed = Some((target, now));
    }

    pub async fn remote_stop(&self) {
        *self.followed.lock().await = None;
        *self.remote.write().await = None;
        self.emit("link://remote", Value::Null);
        self.changed();
    }

    pub fn remote_watch(&self, open: bool) {
        let v = self.watchers.fetch_add(if open { 1 } else { -1 }, Ordering::Relaxed) + if open { 1 } else { -1 };
        if v < 0 {
            self.watchers.store(0, Ordering::Relaxed);
        }
    }

    // one call to the steered device, a get without a body or a post with one, and the error says why it didn't go
    pub async fn remote_call(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
        let target = self.remote.read().await.as_ref().map(|r| (r.id.clone(), r.name.clone())).ok_or("Not steering anything")?;
        let live = self.live_device(&target.0).await.ok_or_else(|| format!("{} isn't around", target.1))?;
        let url = format!("{}{}", live.base(), path);
        let r = self
            .signed(&self.client, url, (&live.id, &live.key), body.as_ref())
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .map_err(|_| format!("Couldn't reach {}", target.1))?;
        let status = r.status().as_u16();
        let text = r.text().await.unwrap_or_default();
        match status {
            200 => Ok(serde_json::from_str(&text).unwrap_or(json!({}))),
            403 => Err(if text.is_empty() { format!("{} doesn't let this computer steer it", target.1) } else { text }),
            409 => Err(format!("Open Mochy on {} first", target.1)),
            _ => Err(format!("{} said no ({})", target.1, status)),
        }
    }

    pub async fn poll_remote(&self) {
        let Some(target) = self.remote.read().await.clone() else { return };
        let answer = self.remote_call("/now", None).await;
        let mut slot = self.remote.write().await;
        let Some(view) = slot.as_mut().filter(|v| v.id == target.id) else { return };
        let was_reachable = view.reachable;
        match answer {
            Ok(now) => {
                view.reachable = true;
                view.shuffle = now.get("shuffle").and_then(|v| v.as_bool()).unwrap_or(false);
                view.repeat = now.get("repeat").and_then(|v| v.as_i64()).unwrap_or(0);
                view.volume = now.get("volume").and_then(|v| v.as_f64()).map(|v| (v as f32).clamp(0.0, 1.0));
                view.stream = now.get("stream").filter(|s| s.is_object()).cloned();
                view.song = now.get("song").and_then(song_from_wire);
                view.playing = now.get("playing").and_then(|v| v.as_bool()).unwrap_or(false);
                view.position = now.get("position").and_then(|v| v.as_f64()).unwrap_or(0.0) / 1000.0;
                view.duration = now.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0) / 1000.0;
                view.liked = now.get("liked").and_then(|v| v.as_bool()).unwrap_or(false);
                view.up_next = now
                    .get("upNext")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|i| Some((i.get("index")?.as_i64()?, song_from_wire(i.get("song")?)?)))
                            .collect()
                    })
                    .unwrap_or_default();
                view.read_at = now_ms();
            }
            Err(_) => view.reachable = false,
        }
        let snapshot = serde_json::to_value(&*view).unwrap_or(Value::Null);
        let came_back = view.reachable && (!was_reachable || self.followed.try_lock().map(|f| f.is_none()).unwrap_or(false));
        drop(slot);
        self.emit("link://remote", snapshot);
        // the first answer, or the device back after being away, takes the whole set of settings again
        if came_back {
            if !was_reachable {
                *self.followed.lock().await = None;
            }
            self.follow_settings().await;
        }
    }

    // a queue picked here plays on the steered device instead, and a long one goes over as a window around the picked song
    pub async fn remote_play(&self, songs: Vec<SongItem>, index: usize, position: f64, mode: &str, title: Option<String>) -> Result<(), String> {
        let playable: Vec<&SongItem> = songs.iter().collect();
        let (window, start) = if mode == "play" {
            let from = index.saturating_sub(50);
            let to = (from + 300).min(playable.len());
            (&playable[from..to], index.min(to.saturating_sub(1)).saturating_sub(from))
        } else {
            (&playable[..], 0)
        };
        let wire: Vec<Value> = window.iter().map(|s| song_to_wire(s, None)).collect();
        let path = match mode {
            "next" => "/next",
            "queue" => "/queue",
            _ => "/play",
        };
        let mut body = json!({ "songs": wire, "index": start, "position": (position * 1000.0) as i64 });
        if let Some(t) = title {
            body["title"] = Value::String(t);
        }
        self.remote_call(path, Some(body)).await?;
        self.poll_remote().await;
        Ok(())
    }
}

// keeping in step through the backup cloud while a phone is away

impl LinkHub {
    // the phone's backup cloud, asked for now and then while it's around, so this computer can keep in step through it once they're apart
    async fn ask_cloud(&self, id: &str, hello: &Value) {
        let Some(device) = self.store.read().await.devices.iter().find(|d| d.id == id).cloned() else { return };
        if device.kind == "tv" || device.kind == KIND || !device.mirror_library || hello.get("mirror").and_then(|v| v.as_bool()) == Some(false) {
            return;
        }
        {
            let mut state = self.cloud.lock().await;
            let asked = state.asked_at.get(id).copied().unwrap_or(0);
            if now_ms() - asked < CLOUD_ASK_GAP_MS {
                return;
            }
            state.asked_at.insert(id.to_string(), now_ms());
        }
        let Some(live) = self.live_device(id).await else { return };
        let Ok(answer) = self.signed(&self.client, format!("{}/cloud", live.base()), (&live.id, &live.key), None).send().await else { return };
        // an older phone has no such call, and one with library sharing off says no
        if !answer.status().is_success() {
            return;
        }
        let Ok(body) = answer.json::<Value>().await else { return };
        let sent = body.get("sealed").and_then(|v| v.as_str()).and_then(|sealed| cloud::open_sealed(&device.key, sealed));
        let mut state = self.cloud.lock().await;
        match sent.and_then(|v| serde_json::from_value::<cloud::CloudAccount>(v).ok()) {
            Some(mut account) => {
                account.from = device.id.clone();
                // a phone that signed in to another cloud, or to another account, starts this computer's uploads over there
                let moved = state.account.as_ref().is_none_or(|old| old.kind != account.kind || old.server_url != account.server_url || old.username != account.username || old.refresh_token != account.refresh_token);
                if moved {
                    state.head = 0;
                    state.lists.clear();
                    state.taken.clear();
                    state.upload_checked_at = 0;
                    state.fetch_checked_at = now_ms();
                }
                state.account = Some(account);
            }
            None if state.account.as_ref().is_some_and(|a| a.from == device.id) => state.account = None,
            None => return,
        }
        self.save_cloud(&state).await;
    }

    // a phone unlinked from here takes its cloud with it
    async fn drop_cloud_from(&self, id: &str) {
        let mut state = self.cloud.lock().await;
        if state.account.as_ref().is_some_and(|a| a.from == id) {
            state.account = None;
            state.taken.remove(id);
            self.save_cloud(&state).await;
        }
    }

    async fn save_cloud(&self, state: &CloudState) {
        if let Ok(json) = serde_json::to_string_pretty(state) {
            let _ = tokio::fs::write(self.library.data_dir().join("Cloud.json"), json).await;
        }
        let label = cloud_label_of(state, &self.store.read().await.devices);
        if let Ok(mut slot) = self.cloud_label.write() {
            *slot = label;
        }
        self.changed();
    }

    // on the phone's backup timer this computer's changes go up to the cloud, and the phone is caught up from its newest backup while it isn't on this wi-fi
    async fn cloud_tick(&self) {
        let mut state = self.cloud.lock().await;
        let Some(mut account) = state.account.clone() else { return };
        let now = now_ms();
        let every = account.every_ms();
        let (auto, phone_id, phone_name) = (account.auto, account.from.clone(), account.phone.clone());
        let mut cloud = cloud::Cloud { account: &mut account, client: &self.client };

        if auto && now - state.upload_checked_at >= every {
            state.upload_checked_at = now;
            let (entries, songs, head) = self.library.journal_since(state.head).await;
            let playlists = self.library.own_playlists().await;
            let lists = playlists_mark(&playlists);
            if !entries.is_empty() || lists != state.lists {
                // only what changed since the last upload, so the phone takes each one once and in order
                let mut body = snapshot::changes_body(&entries, &songs, &[], &playlists, true);
                body["from"] = json!(self.me);
                body["head"] = json!(head);
                let name = format!("mochy-computer-{}-{}.json", self.me, chrono::Utc::now().format("%Y%m%d-%H%M%S"));
                match cloud.upload(&name, serde_json::to_vec(&body).unwrap_or_default()).await {
                    Ok(()) => {
                        state.head = head;
                        state.lists = lists;
                        self.trim_uploads(&mut cloud).await;
                    }
                    Err(e) => eprintln!("[link] couldn't upload to the cloud: {e}"),
                }
            }
        }

        if now - state.fetch_checked_at >= every {
            state.fetch_checked_at = now;
            let device = self.store.read().await.devices.iter().find(|d| d.id == phone_id && d.mirror_library).cloned();
            if let Some(device) = device.filter(|_| !phone_name.is_empty()) {
                if self.live_device(&device.id).await.is_none() {
                    let last = state.taken.get(&device.id).cloned().unwrap_or_default();
                    match self.catch_up_from_backup(&mut cloud, &device, &phone_name, &last).await {
                        Ok(Some(taken)) => {
                            state.taken.insert(device.id.clone(), taken);
                            self.set_status(&device.id, "synced", Some("Caught up through the cloud".into())).await;
                            self.emit("library://changed", Value::Null);
                        }
                        Ok(None) => {}
                        Err(e) => eprintln!("[link] couldn't catch up from the cloud: {e}"),
                    }
                }
            }
        }

        // a renewed dropbox login is kept, so the next tick doesn't renew it again
        state.account = Some(account);
        self.save_cloud(&state).await;
    }

    // the phone's newest backup, when it's newer than the one taken last, and the name taken comes back
    async fn catch_up_from_backup(&self, cloud: &mut cloud::Cloud<'_>, device: &PairedDevice, phone: &str, last: &str) -> Result<Option<String>, String> {
        let stamp = regex::Regex::new(r"-\d{8}-\d{6}\.zip$").map_err(|e| e.to_string())?;
        let prefix = format!("mochy-backup-{phone}");
        let newest = cloud
            .list()
            .await?
            .into_iter()
            .filter(|f| stamp.is_match(&f.name) && stamp.replace(&f.name, "") == prefix && f.name.as_str() > last)
            .max_by(|a, b| a.name.cmp(&b.name));
        let Some(newest) = newest else { return Ok(None) };
        let zip = cloud.download(&newest).await?;
        let device_id = device.id.clone();
        let events_since = device.events_mark.max(now_ms() - 120 * 86_400_000);
        let temp = self.library.data_dir().join(format!("cloud-{}.db", now_ms()));
        let read = tokio::task::spawn_blocking(move || {
            let db = cloud::zip_entry(&zip, "database/library.db").ok_or("the backup has no library in it")?;
            std::fs::write(&temp, db).map_err(|e| e.to_string())?;
            let mut out = snapshot::read(&temp, &device_id, events_since).map_err(|e| e.to_string())?;
            let _ = std::fs::remove_file(&temp);
            // attach any playlist cover images bundled in the phone's backup zip
            if let Some(entries) = cloud::zip_entries(&zip) {
                for pl in &mut out.playlists {
                    if pl.cover_bytes.is_some() {
                        continue;
                    }
                    if let Some((_, bytes)) = entries.iter().find(|(name, data)| {
                        let lower = name.to_ascii_lowercase();
                        let is_img = lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".png") || lower.ends_with(".webp");
                        let in_covers = lower.contains("cover") || lower.contains("playlist");
                        is_img && in_covers && name.contains(&pl.id) && !data.is_empty() && data.len() <= 2 * 1024 * 1024
                    }) {
                        pl.cover_bytes = Some(bytes.clone());
                    }
                }
            }
            Ok::<_, String>(out)
        })
        .await
        .map_err(|e| e.to_string())??;
        self.take_library(device, read).await;
        Ok(Some(newest.name))
    }

    // this computer's oldest uploads past what a phone could still need go
    async fn trim_uploads(&self, cloud: &mut cloud::Cloud<'_>) {
        let mine = format!("mochy-computer-{}-", self.me);
        let Ok(files) = cloud.list().await else { return };
        let mut own: Vec<_> = files.into_iter().filter(|f| f.name.starts_with(&mine)).collect();
        own.sort_by(|a, b| b.name.cmp(&a.name));
        for old in own.iter().skip(CLOUD_KEEP) {
            let _ = cloud.delete(old).await;
        }
    }
}

// what the devices page says about the cloud, none without one
fn cloud_label_of(state: &CloudState, devices: &[PairedDevice]) -> Option<String> {
    let account = state.account.as_ref()?;
    let kind = if account.kind == "WebDav" { "WebDAV" } else { account.kind.as_str() };
    let phone = devices.iter().find(|d| d.id == account.from).map(|d| d.name.as_str()).unwrap_or("your phone");
    Some(format!("Keeps in step with {phone} through {kind} while you're apart"))
}

// a short sum of this computer's playlists, so one renamed, reordered or recoved is uploaded even with no likes or plays since
fn playlists_mark(playlists: &[(LocalPlaylist, Vec<SongItem>)]) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for (list, songs) in playlists {
        list.id.hash(&mut hasher);
        list.name.hash(&mut hasher);
        list.cover.hash(&mut hasher);
        list.description.hash(&mut hasher);
        for song in songs {
            song.id.hash(&mut hasher);
        }
    }
    format!("{:x}", hasher.finish())
}

impl Drop for LinkHub {
    fn drop(&mut self) {
        self.mdns.withdraw(PHONE_SERVICE);
        self.mdns.withdraw(PAIR_SERVICE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn lan_ipv4_ranking_excludes_loopback_link_local_and_demotes_cgnat() {
        assert_eq!(mdns::rank_ipv4(Ipv4Addr::new(127, 0, 0, 1)), None);
        assert_eq!(mdns::rank_ipv4(Ipv4Addr::new(169, 254, 10, 2)), None);
        assert_eq!(mdns::rank_ipv4(Ipv4Addr::new(192, 168, 1, 20)).map(|(r, _)| r), Some(0));
        assert_eq!(mdns::rank_ipv4(Ipv4Addr::new(10, 106, 52, 188)).map(|(r, _)| r), Some(1));
        assert_eq!(mdns::rank_ipv4(Ipv4Addr::new(100, 74, 68, 119)).map(|(r, _)| r), Some(3));
    }

    #[test]
    fn effective_profile_name_prefers_prefs_then_field() {
        let mut s = AppSettings::default();
        s.profile_name = "Fallback".into();
        assert_eq!(effective_profile_name(&s), "Fallback");
        pref_set(&mut s, &["profile", "name"], json!("Kuldip"));
        assert_eq!(effective_profile_name(&s), "Kuldip");
    }

    #[test]
    fn detects_avatar_mime_and_extension() {
        assert_eq!(avatar_mime_from_bytes(&[0x89, b'P', b'N', b'G', 0, 0]), ("image/png", "png"));
        assert_eq!(avatar_mime_from_bytes(b"RIFF1234WEBP...."), ("image/webp", "webp"));
        assert_eq!(avatar_mime_from_bytes(&[0xFF, 0xD8, 0xFF]), ("image/jpeg", "jpg"));
    }

    #[test]
    fn parses_linux_default_gateway_skipping_virtual_ifaces() {
        let route = "\
Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT
tailscale0\t00000000\t01000064\t0003\t0\t0\t10\t00000000\t0\t0\t0
wlo1\t00000000\t0F346A0A\t0003\t0\t0\t600\t00000000\t0\t0\t0
wlo1\t00346A0A\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0
";
        assert_eq!(parse_proc_net_route_gateway(route), Some(Ipv4Addr::new(10, 106, 52, 15)));
    }
}

