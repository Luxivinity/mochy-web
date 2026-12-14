use crate::lyrics::models::LyricsProvider;
use crate::youtube::models::SongItem;
use chrono::{Datelike, Local, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::RwLock;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySong {
    pub id: String,
    pub item: SongItem,
    pub liked_at: Option<i64>,
    pub last_played_at: Option<i64>,
    pub play_count: usize,
    // how long it's really been listened to here, for the listening stats
    #[serde(default)]
    pub listened_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalPlaylist {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub song_ids: Vec<String>,
    pub is_pinned: bool,
    // either a phone style key (gt, gb, bl, bd) or a picked file under playlist_covers
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    // what it's about, the phone's playlist description
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    // keeps fields written by newer builds when this build saves the file back
    #[serde(flatten)]
    extra: HashMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayEvent {
    pub song_id: String,
    pub played_at: i64,
    // how long it was really heard, from this computer's own listen or the device's playTime, 0 when nobody said
    #[serde(default, skip_serializing_if = "is_zero")]
    pub play_time: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

// the song playing right now and how much of it was heard, written down as it goes so quitting or a crash doesn't lose it before the next song starts
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingListen {
    pub song: SongItem,
    pub started_at: i64,
    pub listened_ms: i64,
}

// a song dropped in its first seconds, so it and an artist skipped again and again stay out of recommendations for a while (ListeningSignals.kt)
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Skip {
    pub song_id: String,
    pub artists: Vec<String>,
    pub at: i64,
}

// what home's recommendations grow from, the last three months of plays, the newest likes, recent skips and this month's artists
#[derive(Clone, Debug, Default)]
pub struct Listening {
    pub plays: Vec<(SongItem, i64)>,
    pub liked: Vec<SongItem>,
    pub skips: Vec<Skip>,
    // youtube artists by plays in the last 30 days, id, name and plays, most first
    pub top_artists: Vec<(String, String, usize)>,
}

// one change made here that the paired devices haven't heard about yet, a like, an unlike or a play
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    pub seq: u64,
    pub kind: String,
    pub song_id: String,
    pub at: i64,
    #[serde(default)]
    pub play_time: i64,
}

// a playlist that lives on a paired device, mirrored here read-only and replaced on every sync
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirroredPlaylist {
    pub id: String,
    pub device_id: String,
    pub device_name: String,
    pub name: String,
    pub song_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

// one playlist received from a paired device or backup, carrying its cover choice or raw cover bytes
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemotePlaylist {
    pub id: String,
    pub name: String,
    pub song_ids: Vec<String>,
    pub cover: Option<String>,
    pub description: Option<String>,
    pub cover_bytes: Option<Vec<u8>>,
}

// what a paired device's library said at the last sync, in this app's own terms
#[derive(Clone, Debug, Default)]
pub struct RemoteLibrary {
    pub songs: HashMap<String, SongItem>,
    pub liked: Vec<(String, i64)>,
    pub known: HashSet<String>,
    pub playlists: Vec<RemotePlaylist>,
    // song, when it was played (utc) and how long it was heard
    pub events: Vec<(String, i64, i64)>,
    // the newest play's time as the device itself wrote it, for asking only for what came after next time
    pub events_mark: Option<i64>,
}

// what another device pushed here, the songs it talks about, its plays and what it liked or unliked
#[derive(Clone, Debug, Default)]
pub struct IncomingChanges {
    pub songs: Vec<SongItem>,
    // song, when (utc) and how long it was heard
    pub plays: Vec<(String, i64, i64)>,
    pub liked: Vec<String>,
    pub unliked: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopSongEntry {
    pub song: SongItem,
    pub plays: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopArtistEntry {
    pub name: String,
    pub id: Option<String>,
    pub plays: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthRecap {
    pub month_label: String,
    pub plays: usize,
    pub minutes: usize,
    pub top_songs: Vec<TopSongEntry>,
    pub top_artists: Vec<TopArtistEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerSession {
    pub queue: Vec<SongItem>,
    pub index: usize,
    pub position: f64,
    pub title: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderMeta {
    pub id: String,
    pub display_name: String,
    pub detail: String,
    pub enabled: bool,
}

fn default_player_bar_style() -> String {
    "auto".to_string()
}

fn default_true() -> bool {
    true
}

fn default_audio_quality() -> String {
    "auto".to_string()
}

fn default_extra_prefs() -> serde_json::Value {
    serde_json::json!({})
}

fn default_shared_folders() -> Vec<String> {
    dirs::audio_dir()
        .filter(|d| d.is_dir())
        .map(|d| vec![d.to_string_lossy().into_owned()])
        .unwrap_or_default()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default = "default_player_bar_style")]
    pub player_bar_style: String,
    pub high_quality_audio: bool,
    pub normalize_volume: bool,
    pub hide_explicit: bool,
    pub lyrics_blur: bool,
    pub lyrics_glow: bool,
    pub animated_backgrounds: bool,
    pub lyrics_size: f64,
    // default lyrics timing offset in milliseconds, positive advances lyrics earlier
    #[serde(default)]
    pub lyrics_offset_ms: i32,
    pub lyrics_position: String,
    pub lyrics_open: bool,
    pub player_volume: f64,
    pub profile_name: String,
    pub recent_searches: Vec<String>,
    pub lyrics_provider_order: Vec<String>,
    pub lyrics_providers_disabled: Vec<String>,
    // folders whose songs play here and stream to paired devices (flac included)
    #[serde(default = "default_shared_folders")]
    pub shared_folders: Vec<String>,
    // individual audio files imported in-place without copying, played straight from disk
    #[serde(default)]
    pub local_files: Vec<String>,
    #[serde(default = "default_true")]
    pub share_local_files: bool,
    // the name paired devices see, and empty means the computer's own name
    #[serde(default)]
    pub device_name: String,
    #[serde(default = "default_true")]
    pub hero_auto_turn: bool,
    #[serde(default = "default_audio_quality")]
    pub audio_quality: String,
    #[serde(default = "default_extra_prefs")]
    pub prefs: serde_json::Value,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            player_bar_style: default_player_bar_style(),
            high_quality_audio: true,
            normalize_volume: true,
            hide_explicit: false,
            lyrics_blur: true,
            lyrics_glow: true,
            animated_backgrounds: true,
            lyrics_size: 1.0,
            lyrics_offset_ms: 0,
            lyrics_position: "left".to_string(),
            lyrics_open: false,
            player_volume: 1.0,
            profile_name: String::new(),
            recent_searches: Vec::new(),
            lyrics_provider_order: LyricsProvider::DEFAULT_ORDER
                .iter()
                .map(|p| p.as_str().to_string())
                .collect(),
            lyrics_providers_disabled: Vec::new(),
            shared_folders: default_shared_folders(),
            local_files: Vec::new(),
            share_local_files: true,
            device_name: String::new(),
            hero_auto_turn: true,
            audio_quality: default_audio_quality(),
            prefs: default_extra_prefs(),
        }
    }
}

impl AppSettings {
    pub fn ordered_providers(&self) -> Vec<LyricsProvider> {
        let mut seen = HashSet::new();
        let mut order = Vec::new();
        for s in &self.lyrics_provider_order {
            if let Some(p) = LyricsProvider::from_str(s) {
                if seen.insert(p) {
                    order.push(p);
                }
            }
        }
        for p in LyricsProvider::DEFAULT_ORDER {
            if seen.insert(p) {
                order.push(p);
            }
        }
        order
    }

    pub fn ordered_enabled_providers(&self) -> Vec<LyricsProvider> {
        let disabled: HashSet<LyricsProvider> = self
            .lyrics_providers_disabled
            .iter()
            .filter_map(|s| LyricsProvider::from_str(s))
            .collect();
        self.ordered_providers()
            .into_iter()
            .filter(|p| !disabled.contains(p))
            .collect()
    }

    pub fn provider_metas(&self) -> Vec<ProviderMeta> {
        let disabled: HashSet<LyricsProvider> = self
            .lyrics_providers_disabled
            .iter()
            .filter_map(|s| LyricsProvider::from_str(s))
            .collect();
        self.ordered_providers()
            .into_iter()
            .map(|p| ProviderMeta {
                id: p.as_str().to_string(),
                display_name: p.display_name().to_string(),
                detail: p.detail().to_string(),
                enabled: !disabled.contains(&p),
            })
            .collect()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreData {
    #[serde(default)]
    songs: HashMap<String, LibrarySong>,
    #[serde(default)]
    playlists: Vec<LocalPlaylist>,
    #[serde(default)]
    events: Vec<PlayEvent>,
    #[serde(default)]
    session: Option<PlayerSession>,
    #[serde(default)]
    settings: AppSettings,
    #[serde(default)]
    journal: Vec<JournalEntry>,
    #[serde(default)]
    journal_seq: u64,
    #[serde(default)]
    mirrored: Vec<MirroredPlaylist>,
    // ids of mirrored playlists the listener put in their own playlists, kept apart since every sync replaces the mirrors
    #[serde(default)]
    shown_mirrored: Vec<String>,
    #[serde(default)]
    skips: Vec<Skip>,
    // per-song lyrics timing offsets in milliseconds, positive advances lyrics earlier
    #[serde(default)]
    lyrics_offsets: HashMap<String, i32>,
    // keeps top-level fields from other builds intact when saving the shared file
    #[serde(flatten)]
    extra: HashMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSummary {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub song_ids: Vec<String>,
    pub is_pinned: bool,
    pub covers: Vec<String>,
    // chosen style key or local cover path, when the listener picked one
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    // set for a playlist mirrored from a paired device
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    // a device's playlist the listener chose to see among their own playlists and in the sidebar
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_my_playlists: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySnapshot {
    pub liked_ids: Vec<String>,
    pub liked_songs: Vec<SongItem>,
    pub recent_songs: Vec<SongItem>,
    pub playlists: Vec<PlaylistSummary>,
    pub on_repeat: Option<SongItem>,
    pub forgotten_favorites: Vec<SongItem>,
    pub gacha_pool: Vec<SongItem>,
    pub recap: MonthRecap,
    pub device_playlists: Vec<PlaylistSummary>,
    #[serde(default)]
    pub lyrics_offsets: HashMap<String, i32>,
}

pub struct Library {
    path: PathBuf,
    data: RwLock<StoreData>,
}

impl Library {
    // the open profile's library, and the first profile's is where it always was
    pub fn new() -> Arc<Self> {
        let dir = crate::profiles::active_data_dir();
        Self::open(dir.join("Library.json"))
    }

    // opens a library at a specific path without touching the user's real store
    pub fn open(path: PathBuf) -> Arc<Self> {
        let data: StoreData = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        Arc::new(Self {
            path,
            data: RwLock::new(data),
        })
    }

    // re-reads the library from disk, replacing what's in memory
    pub async fn reload(&self) {
        let Ok(raw) = fs::read_to_string(&self.path) else {
            return;
        };
        let Ok(parsed) = serde_json::from_str::<StoreData>(&raw) else {
            return;
        };
        *self.data.write().await = parsed;
    }

    fn now_ms() -> i64 {
        Utc::now().timestamp_millis()
    }

    // the folder the library lives in, where the link and the local file index keep their own files
    pub fn data_dir(&self) -> PathBuf {
        self.path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."))
    }

    // where picked playlist cover pictures are stored on disk
    pub fn covers_dir(&self) -> PathBuf {
        self.data_dir().join("playlist_covers")
    }

    // where synced covers for paired-device playlists are cached on disk
    pub fn mirrored_covers_dir(&self) -> PathBuf {
        self.data_dir().join("mirrored_covers")
    }

    // raw bytes and mime for a local playlist's custom picture cover, for LAN and cloud sync
    pub async fn playlist_cover_bytes(&self, id: &str) -> Option<(Vec<u8>, &'static str)> {
        let cover = self.data.read().await.playlists.iter().find(|p| p.id == id)?.cover.clone()?;
        let path = Path::new(&cover);
        if !path.is_absolute() || !path.is_file() {
            return None;
        }
        let bytes = fs::read(path).ok()?;
        let mime = match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("png") => "image/png",
            Some("webp") => "image/webp",
            _ => "image/jpeg",
        };
        Some((bytes, mime))
    }

    fn remove_managed_cover(&self, cover: Option<&str>) {
        let Some(path) = cover.map(Path::new) else {
            return;
        };
        if path.parent() == Some(self.covers_dir().as_path()) {
            let _ = fs::remove_file(path);
        }
    }

    async fn save(&self, store: &StoreData) {
        if let Some(dir) = self.path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(store) {
            // swap through a temp file so another app reading the library never sees half a write
            let tmp = self.path.with_extension("json.tmp");
            if fs::write(&tmp, &json).is_ok() && fs::rename(&tmp, &self.path).is_ok() {
                return;
            }
            let _ = fs::write(&self.path, json);
        }
    }

    fn upsert_song<'a>(store: &'a mut StoreData, song: &SongItem) -> &'a mut LibrarySong {
        let entry = store
            .songs
            .entry(song.id.clone())
            .or_insert_with(|| LibrarySong {
                id: song.id.clone(),
                item: song.clone(),
                liked_at: None,
                last_played_at: None,
                play_count: 0,
                listened_ms: 0,
            });
        entry.item.title = song.title.clone();
        if !song.artists.is_empty() {
            entry.item.artists = song.artists.clone();
        }
        if song.album.is_some() {
            entry.item.album = song.album.clone();
        }
        if !song.thumbnail.is_empty() {
            entry.item.thumbnail = song.thumbnail.clone();
        }
        if song.duration.is_some() {
            entry.item.duration = song.duration;
        }
        entry
    }

    // a file on this computer only means something here, the other devices never hear of it
    fn journaled(song: &SongItem) -> bool {
        song.source.as_deref() != Some("local")
    }

    fn journal(store: &mut StoreData, kind: &str, song_id: &str, at: i64, play_time: i64) {
        store.journal_seq += 1;
        let seq = store.journal_seq;
        store.journal.push(JournalEntry {
            seq,
            kind: kind.to_string(),
            song_id: song_id.to_string(),
            at,
            play_time,
        });
        // a device that never comes back mustn't grow this forever
        if store.journal.len() > 20_000 {
            let drop = store.journal.len() - 20_000;
            store.journal.drain(..drop);
        }
    }

    pub async fn toggle_like(&self, song: SongItem) -> bool {
        let mut store = self.data.write().await;
        let now = Self::now_ms();
        let entry = Self::upsert_song(&mut store, &song);
        let is_liked = if entry.liked_at.is_some() {
            entry.liked_at = None;
            false
        } else {
            entry.liked_at = Some(now);
            true
        };
        if Self::journaled(&song) {
            Self::journal(&mut store, if is_liked { "like" } else { "unlike" }, &song.id, now, 0);
        }
        self.save(&store).await;
        is_liked
    }

    // at is when it started, the same moment record_listen later sends to the devices, so a play that comes back from one is known as this one
    pub async fn record_play(&self, song: SongItem, at: i64) {
        let mut store = self.data.write().await;
        let entry = Self::upsert_song(&mut store, &song);
        entry.last_played_at = Some(at);
        entry.play_count += 1;
        store.events.push(PlayEvent {
            song_id: song.id,
            played_at: at,
            play_time: 0,
        });
        self.save(&store).await;
    }

    fn pending_path(&self) -> PathBuf {
        self.data_dir().join("PendingListen.json")
    }

    fn read_pending(&self) -> Option<PendingListen> {
        fs::read(self.pending_path()).ok().and_then(|b| serde_json::from_slice(&b).ok())
    }

    // the song still playing, saved every so often so its listen survives the app closing mid song
    pub fn checkpoint_listen(&self, pending: &PendingListen) {
        let path = self.pending_path();
        if let Ok(json) = serde_json::to_vec(pending) {
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, json).is_ok() {
                let _ = fs::rename(&tmp, &path);
            }
        }
    }

    // a song the app closed in the middle of last time, counted now as the listen it was
    pub async fn finish_pending_listen(&self) {
        let pending = self.read_pending();
        let _ = fs::remove_file(self.pending_path());
        if let Some(p) = pending {
            self.record_listen(p.song, p.started_at, p.listened_ms).await;
        }
    }

    // a play that's over, how long it was really heard, which is what the other devices count towards their stats
    pub async fn record_listen(&self, song: SongItem, started_at: i64, listened_ms: i64) {
        // this listen is over, so what was saved of it while it played isn't needed any more
        if self.read_pending().is_some_and(|p| p.started_at == started_at && p.song.id == song.id) {
            let _ = fs::remove_file(self.pending_path());
        }
        let skipped = is_skip(&song, listened_ms);
        if listened_ms < 5_000 && !skipped {
            return;
        }
        let mut store = self.data.write().await;
        // the play it started with; one that already has its time was counted by an earlier call (a checkpoint racing the song's end)
        let event = store.events.iter().rposition(|e| e.song_id == song.id && e.played_at == started_at);
        if event.is_some_and(|i| store.events[i].play_time > 0) {
            return;
        }
        if skipped {
            let artists = song.artists.iter().map(|a| a.name.clone()).collect();
            store.skips.push(Skip { song_id: song.id.clone(), artists, at: Self::now_ms() });
            if store.skips.len() > MAX_SKIPS {
                let drop = store.skips.len() - MAX_SKIPS;
                store.skips.drain(..drop);
            }
        }
        if listened_ms >= 5_000 {
            if let Some(i) = event {
                store.events[i].play_time = listened_ms;
            }
            let entry = Self::upsert_song(&mut store, &song);
            entry.listened_ms += listened_ms;
            if Self::journaled(&song) {
                Self::journal(&mut store, "play", &song.id, started_at, listened_ms);
            }
        }
        self.save(&store).await;
    }

    // what the recommendations need, read in one go so home builds its rows without holding the library
    pub async fn listening(&self) -> Listening {
        let store = self.data.read().await;
        let now = Self::now_ms();
        let song = |id: &str| store.songs.get(id).map(|s| s.item.clone());
        let plays = store
            .events
            .iter()
            .filter(|e| now - e.played_at <= 90 * DAY_MS)
            .filter_map(|e| Some((song(&e.song_id)?, e.played_at)))
            .collect();

        let mut liked: Vec<&LibrarySong> = store.songs.values().filter(|s| s.liked_at.is_some()).collect();
        liked.sort_by_key(|s| std::cmp::Reverse(s.liked_at));
        let liked = liked.into_iter().take(50).map(|s| s.item.clone()).collect();

        let skips = store.skips.iter().filter(|s| now - s.at <= 14 * DAY_MS).cloned().collect();

        let mut artists: HashMap<String, (String, usize)> = HashMap::new();
        for event in store.events.iter().filter(|e| now - e.played_at <= 30 * DAY_MS) {
            let Some(entry) = store.songs.get(&event.song_id) else { continue };
            for artist in &entry.item.artists {
                // only youtube channels have a page to grow rows from
                let Some(id) = artist.id.as_deref().filter(|id| id.starts_with("UC")) else { continue };
                artists.entry(id.to_string()).or_insert_with(|| (artist.name.clone(), 0)).1 += 1;
            }
        }
        let mut top_artists: Vec<(String, String, usize)> = artists.into_iter().map(|(id, (name, plays))| (id, name, plays)).collect();
        top_artists.sort_by(|a, b| b.2.cmp(&a.2));
        top_artists.truncate(14);

        Listening { plays, liked, skips, top_artists }
    }

    // the playlists made on this computer with their songs, for a device to keep a copy of
    pub async fn own_playlists(&self) -> Vec<(LocalPlaylist, Vec<SongItem>)> {
        let store = self.data.read().await;
        store
            .playlists
            .iter()
            .map(|p| (p.clone(), p.song_ids.iter().filter_map(|id| store.songs.get(id)).map(|s| s.item.clone()).filter(Self::journaled).collect()))
            .collect()
    }

    // minutes really listened on this computer, across every song
    pub async fn listened_minutes(&self) -> i64 {
        self.data.read().await.songs.values().map(|s| s.listened_ms).sum::<i64>() / 60_000
    }

    pub async fn is_liked(&self, id: &str) -> bool {
        self.data
            .read()
            .await
            .songs
            .get(id)
            .map(|s| s.liked_at.is_some())
            .unwrap_or(false)
    }

    pub async fn song(&self, id: &str) -> Option<SongItem> {
        self.data.read().await.songs.get(id).map(|s| s.item.clone())
    }

    // the changes a device hasn't heard yet, and the songs they talk about, oldest first
    pub async fn journal_since(&self, seq: u64) -> (Vec<JournalEntry>, Vec<(SongItem, Option<i64>)>, u64) {
        let store = self.data.read().await;
        let entries: Vec<JournalEntry> = store.journal.iter().filter(|e| e.seq > seq).cloned().collect();
        let mut seen = HashSet::new();
        let songs = entries
            .iter()
            .filter(|e| seen.insert(e.song_id.clone()))
            .filter_map(|e| store.songs.get(&e.song_id).map(|s| (s.item.clone(), s.liked_at)))
            .collect();
        (entries, songs, store.journal_seq)
    }

    // every like here, for a device synced for the first time so nothing liked before pairing is lost
    pub async fn all_liked(&self) -> Vec<(SongItem, i64)> {
        let store = self.data.read().await;
        store
            .songs
            .values()
            .filter(|s| Self::journaled(&s.item))
            .filter_map(|s| s.liked_at.map(|at| (s.item.clone(), at)))
            .collect()
    }

    pub async fn journal_head(&self) -> u64 {
        self.data.read().await.journal_seq
    }

    // entries every device already has can go
    pub async fn prune_journal(&self, delivered_to_all: u64) {
        let mut store = self.data.write().await;
        let before = store.journal.len();
        store.journal.retain(|e| e.seq > delivered_to_all);
        if store.journal.len() != before {
            self.save(&store).await;
        }
    }

    // folds in a paired device's library, its likes and plays count here, its playlists show read-only, and a like it took back is taken back here too
    pub async fn apply_remote(&self, device_id: &str, device_name: &str, remote: RemoteLibrary, last_sync_at: i64) -> usize {
        let mut store = self.data.write().await;
        let now = Self::now_ms();
        let mut referenced: HashSet<String> = HashSet::new();
        referenced.extend(remote.liked.iter().map(|(id, _)| id.clone()));
        for p in &remote.playlists {
            referenced.extend(p.song_ids.iter().cloned());
        }
        referenced.extend(remote.events.iter().map(|(id, _, _)| id.clone()));
        for id in &referenced {
            if let Some(song) = remote.songs.get(id) {
                Self::upsert_song(&mut store, song);
            }
        }

        let liked_there: HashSet<&str> = remote.liked.iter().map(|(id, _)| id.as_str()).collect();
        let mut changed = 0usize;
        for (id, at) in &remote.liked {
            if let Some(entry) = store.songs.get_mut(id) {
                if entry.liked_at.is_none() {
                    entry.liked_at = Some(if *at > 0 { *at } else { now });
                    changed += 1;
                }
            }
        }
        // only a like the device has already had a chance to hear about can have been taken back there
        if last_sync_at > 0 {
            for entry in store.songs.values_mut() {
                if let Some(at) = entry.liked_at {
                    if at < last_sync_at && remote.known.contains(&entry.id) && !liked_there.contains(entry.id.as_str()) {
                        entry.liked_at = None;
                        changed += 1;
                    }
                }
            }
        }

        let old_covers: Vec<String> = store
            .mirrored
            .iter()
            .filter(|p| p.device_id == device_id)
            .filter_map(|p| p.cover.clone())
            .collect();
        store.mirrored.retain(|p| p.device_id != device_id);
        let mdir = self.mirrored_covers_dir();
        let mut kept_covers: HashSet<String> = HashSet::new();
        for p in remote.playlists {
            let ids: Vec<String> = p.song_ids.into_iter().filter(|id| store.songs.contains_key(id)).collect();
            if ids.is_empty() {
                continue;
            }
            let cover = if let Some(bytes) = p.cover_bytes.filter(|b| !b.is_empty()) {
                let _ = fs::create_dir_all(&mdir);
                let safe_dev: String = device_id.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
                let safe_pid: String = p.id.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
                let ext = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) { "png" } else if bytes.starts_with(b"RIFF") { "webp" } else { "jpg" };
                let dest = mdir.join(format!("{safe_dev}.{safe_pid}.{ext}"));
                if fs::write(&dest, &bytes).is_ok() {
                    let s = dest.to_string_lossy().into_owned();
                    kept_covers.insert(s.clone());
                    Some(s)
                } else {
                    p.cover
                }
            } else {
                if let Some(c) = &p.cover {
                    kept_covers.insert(c.clone());
                }
                p.cover
            };
            store.mirrored.push(MirroredPlaylist {
                id: format!("link:{}:{}", device_id, p.id),
                device_id: device_id.to_string(),
                device_name: device_name.to_string(),
                name: p.name,
                song_ids: ids,
                cover,
                description: p.description,
            });
        }
        for old in old_covers {
            if !kept_covers.contains(&old) && Path::new(&old).starts_with(&mdir) {
                let _ = fs::remove_file(&old);
            }
        }

        let mut have: HashSet<(String, i64)> = store.events.iter().map(|e| (e.song_id.clone(), e.played_at)).collect();
        let mut added = Vec::new();
        for (id, at, play_time) in remote.events {
            if store.songs.contains_key(&id) && have.insert((id.clone(), at)) {
                added.push(PlayEvent { song_id: id, played_at: at, play_time });
            }
        }
        for ev in &added {
            if let Some(entry) = store.songs.get_mut(&ev.song_id) {
                entry.play_count += 1;
                if entry.last_played_at.map(|t| t < ev.played_at).unwrap_or(true) {
                    entry.last_played_at = Some(ev.played_at);
                }
            }
        }
        changed += added.len();
        store.events.extend(added);
        store.events.sort_by_key(|e| e.played_at);
        if store.events.len() > MAX_EVENTS {
            let drop = store.events.len() - MAX_EVENTS;
            store.events.drain(..drop);
        }
        self.save(&store).await;
        changed
    }

    // a device pushed what happened on it, the songs it mentions, its plays, its likes and unlikes
    pub async fn apply_changes(&self, changes: IncomingChanges) {
        let mut store = self.data.write().await;
        let now = Self::now_ms();
        for song in &changes.songs {
            Self::upsert_song(&mut store, song);
        }
        for id in &changes.liked {
            if let Some(entry) = store.songs.get_mut(id) {
                if entry.liked_at.is_none() {
                    entry.liked_at = Some(now);
                }
            }
        }
        for id in &changes.unliked {
            if let Some(entry) = store.songs.get_mut(id) {
                entry.liked_at = None;
            }
        }
        let mut have: HashSet<(String, i64)> = store.events.iter().map(|e| (e.song_id.clone(), e.played_at)).collect();
        for (id, at, play_time) in changes.plays {
            if !store.songs.contains_key(&id) || !have.insert((id.clone(), at)) {
                continue;
            }
            if let Some(entry) = store.songs.get_mut(&id) {
                entry.play_count += 1;
                if entry.last_played_at.map(|t| t < at).unwrap_or(true) {
                    entry.last_played_at = Some(at);
                }
            }
            store.events.push(PlayEvent { song_id: id, played_at: at, play_time });
        }
        store.events.sort_by_key(|e| e.played_at);
        self.save(&store).await;
    }

    // this library for another computer running mochy, likes, playlists and the last months of plays
    pub async fn export(&self) -> serde_json::Value {
        let store = self.data.read().await;
        let since = Self::now_ms() - 120 * 86_400_000;
        let mut ids: HashSet<&str> = HashSet::new();
        let liked: Vec<serde_json::Value> = store
            .songs
            .values()
            .filter(|s| Self::journaled(&s.item))
            .filter_map(|s| s.liked_at.map(|at| (s, at)))
            .map(|(s, at)| {
                ids.insert(s.id.as_str());
                serde_json::json!({ "id": s.id, "at": at })
            })
            .collect();
        let playlists: Vec<serde_json::Value> = store
            .playlists
            .iter()
            .map(|p| {
                ids.extend(p.song_ids.iter().map(|s| s.as_str()));
                let mut obj = serde_json::json!({ "id": p.id, "name": p.name, "songIds": p.song_ids });
                if let Some(desc) = &p.description {
                    obj["description"] = serde_json::json!(desc);
                }
                if let Some(cover) = &p.cover {
                    if let Some(data_uri) = cover_as_data_uri(cover) {
                        obj["cover"] = serde_json::json!(data_uri);
                    } else {
                        obj["cover"] = serde_json::json!(cover);
                    }
                }
                obj
            })
            .collect();
        let events: Vec<serde_json::Value> = store
            .events
            .iter()
            .filter(|e| e.played_at >= since)
            .map(|e| {
                ids.insert(e.song_id.as_str());
                serde_json::json!({ "songId": e.song_id, "at": e.played_at, "playTime": e.play_time })
            })
            .collect();
        let songs: Vec<&SongItem> = ids
            .iter()
            .filter_map(|id| store.songs.get(*id))
            .map(|s| &s.item)
            .filter(|s| Self::journaled(s))
            .collect();
        serde_json::json!({ "songs": songs, "liked": liked, "playlists": playlists, "events": events })
    }

    pub async fn forget_device(&self, device_id: &str) {
        let mut store = self.data.write().await;
        let mdir = self.mirrored_covers_dir();
        for p in store.mirrored.iter().filter(|p| p.device_id == device_id) {
            if let Some(c) = &p.cover {
                if Path::new(c).starts_with(&mdir) {
                    let _ = fs::remove_file(c);
                }
            }
        }
        store.mirrored.retain(|p| p.device_id != device_id);
        let prefix = format!("link:{device_id}:");
        store.shown_mirrored.retain(|id| !id.starts_with(&prefix));
        self.save(&store).await;
    }

    // puts a device's playlist among the listener's own playlists, or takes it back out; true when it's now shown
    pub async fn toggle_in_my_playlists(&self, id: &str) -> bool {
        let mut store = self.data.write().await;
        let shown = if let Some(at) = store.shown_mirrored.iter().position(|s| s == id) {
            store.shown_mirrored.remove(at);
            false
        } else {
            store.shown_mirrored.push(id.to_string());
            true
        };
        self.save(&store).await;
        shown
    }

    // the id is picked before the playlist exists, so a generated cover previewed while it's being made looks the same once it's saved
    pub async fn create_playlist(&self, id: String, name: String, description: Option<String>, cover: Option<String>) -> LocalPlaylist {
        let mut store = self.data.write().await;
        let playlist = LocalPlaylist {
            id,
            name,
            created_at: Self::now_ms(),
            song_ids: Vec::new(),
            is_pinned: true,
            cover,
            description,
            extra: HashMap::new(),
        };
        store.playlists.push(playlist.clone());
        self.save(&store).await;
        playlist
    }

    // saves a generated style key or picked cover path, or clears it back to the songs' covers
    pub async fn set_playlist_cover(&self, id: &str, cover: Option<String>) -> bool {
        let next = cover.map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
        let old = {
            let mut store = self.data.write().await;
            let Some(p) = store.playlists.iter_mut().find(|p| p.id == id) else {
                return false;
            };
            let prev = p.cover.clone();
            p.cover = next.clone();
            self.save(&store).await;
            prev
        };
        if old != next {
            self.remove_managed_cover(old.as_deref());
        }
        true
    }

    pub async fn edit_playlist(&self, id: &str, name: String, description: Option<String>) {
        let mut store = self.data.write().await;
        if let Some(p) = store.playlists.iter_mut().find(|p| p.id == id) {
            p.name = name;
            p.description = description;
            self.save(&store).await;
        }
    }

    // a song dragged onto another's spot in one of your playlists, found by id since the page leaves out songs the library no longer has
    pub async fn move_in_playlist(&self, id: &str, song_id: &str, onto: &str) {
        let mut store = self.data.write().await;
        let Some(p) = store.playlists.iter_mut().find(|p| p.id == id) else { return };
        let (Some(from), Some(to)) = (p.song_ids.iter().position(|s| s == song_id), p.song_ids.iter().position(|s| s == onto)) else { return };
        if from == to {
            return;
        }
        let song = p.song_ids.remove(from);
        p.song_ids.insert(to, song);
        self.save(&store).await;
    }

    pub async fn toggle_pin(&self, id: &str) {
        let mut store = self.data.write().await;
        if let Some(p) = store.playlists.iter_mut().find(|p| p.id == id) {
            p.is_pinned = !p.is_pinned;
            self.save(&store).await;
        }
    }

    pub async fn delete_playlist(&self, id: &str) {
        let old = {
            let mut store = self.data.write().await;
            let prev = store.playlists.iter().find(|p| p.id == id).and_then(|p| p.cover.clone());
            store.playlists.retain(|p| p.id != id);
            self.save(&store).await;
            prev
        };
        self.remove_managed_cover(old.as_deref());
    }

    // songs into a playlist, a whole album or playlist at once, saved once instead of once per song, and songs already there are left where they are
    pub async fn add_all_to_playlist(&self, songs: Vec<SongItem>, playlist_id: &str) {
        let mut store = self.data.write().await;
        for song in &songs {
            Self::upsert_song(&mut store, song);
        }
        if let Some(p) = store.playlists.iter_mut().find(|p| p.id == playlist_id) {
            for song in songs {
                if !p.song_ids.contains(&song.id) {
                    p.song_ids.push(song.id);
                }
            }
        }
        self.save(&store).await;
    }

    pub async fn remove_from_playlist(&self, song_id: &str, playlist_id: &str) {
        let mut store = self.data.write().await;
        if let Some(p) = store.playlists.iter_mut().find(|p| p.id == playlist_id) {
            p.song_ids.retain(|id| id != song_id);
        }
        self.save(&store).await;
    }

    pub async fn clear_history(&self) {
        let mut store = self.data.write().await;
        store.events.clear();
        for song in store.songs.values_mut() {
            song.last_played_at = None;
            song.play_count = 0;
        }
        self.save(&store).await;
    }

    pub async fn save_session(&self, session: PlayerSession) {
        let mut store = self.data.write().await;
        store.session = Some(session);
        self.save(&store).await;
    }

    pub async fn get_session(&self) -> Option<PlayerSession> {
        self.data.read().await.session.clone()
    }

    pub async fn get_settings(&self) -> AppSettings {
        self.data.read().await.settings.clone()
    }

    pub async fn update_settings(&self, settings: AppSettings) -> AppSettings {
        let mut store = self.data.write().await;
        store.settings = settings.clone();
        self.save(&store).await;
        settings
    }

    pub fn store_size_bytes(&self) -> u64 {
        fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0)
    }

    pub async fn export_json(&self) -> Result<String, String> {
        let store = self.data.read().await;
        let mut value = serde_json::to_value(&*store).map_err(|e| e.to_string())?;
        // embed custom playlist cover files as base64 so backups carry covers across machines
        let mut cover_map = serde_json::Map::new();
        for p in &store.playlists {
            if let Some(uri) = p.cover.as_deref().and_then(cover_as_data_uri) {
                cover_map.insert(p.id.clone(), serde_json::Value::String(uri));
            }
        }
        if !cover_map.is_empty() {
            if let Some(obj) = value.as_object_mut() {
                obj.insert("playlistCoverData".into(), serde_json::Value::Object(cover_map));
            }
        }
        serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
    }

    pub async fn import_json(&self, raw: &str) -> Result<LibrarySnapshot, String> {
        let mut parsed: StoreData = serde_json::from_str(raw).map_err(|e| format!("Invalid backup file: {}", e))?;
        if let Some(serde_json::Value::Object(map)) = parsed.extra.remove("playlistCoverData") {
            let dir = self.covers_dir();
            let _ = fs::create_dir_all(&dir);
            for p in &mut parsed.playlists {
                if let Some(uri) = map.get(&p.id).and_then(|v| v.as_str()) {
                    if let Some((bytes, ext)) = decode_data_uri(uri) {
                        let safe: String = p.id.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
                        let dest = dir.join(format!("img.{safe}.restored.{ext}"));
                        if fs::write(&dest, &bytes).is_ok() {
                            p.cover = Some(dest.to_string_lossy().into_owned());
                        }
                    }
                }
            }
        }
        {
            let mut store = self.data.write().await;
            *store = parsed;
            self.save(&store).await;
        }
        Ok(self.snapshot().await)
    }

    pub async fn snapshot(&self) -> LibrarySnapshot {
        let store = self.data.read().await;
        let now = Self::now_ms();

        // liked songs, newest first
        let mut liked_entries: Vec<&LibrarySong> = store
            .songs
            .values()
            .filter(|s| s.liked_at.is_some())
            .collect();
        liked_entries.sort_by(|a, b| b.liked_at.cmp(&a.liked_at));
        let liked_songs: Vec<SongItem> = liked_entries
            .into_iter()
            .take(2000)
            .map(|s| s.item.clone())
            .collect();
        let liked_ids: Vec<String> = liked_songs.iter().map(|s| s.id.clone()).collect();

        // recent songs, newest first
        let mut recent_entries: Vec<&LibrarySong> = store
            .songs
            .values()
            .filter(|s| s.last_played_at.is_some())
            .collect();
        recent_entries.sort_by(|a, b| b.last_played_at.cmp(&a.last_played_at));
        let recent_songs: Vec<SongItem> = recent_entries
            .into_iter()
            .take(300)
            .map(|s| s.item.clone())
            .collect();

        // playlists
        let playlists: Vec<PlaylistSummary> = store
            .playlists
            .iter()
            .map(|p| {
                let covers: Vec<String> = p
                    .song_ids
                    .iter()
                    .take(4)
                    .filter_map(|id| store.songs.get(id).map(|s| s.item.thumbnail.clone()))
                    .filter(|t| !t.is_empty())
                    .collect();
                PlaylistSummary {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    created_at: p.created_at,
                    song_ids: p.song_ids.clone(),
                    is_pinned: p.is_pinned,
                    covers,
                    cover: p.cover.clone(),
                    description: p.description.clone(),
                    device_name: None,
                    device_id: None,
                    in_my_playlists: false,
                }
            })
            .collect();

        let device_playlists: Vec<PlaylistSummary> = store
            .mirrored
            .iter()
            .map(|p| PlaylistSummary {
                id: p.id.clone(),
                name: p.name.clone(),
                created_at: 0,
                song_ids: p.song_ids.clone(),
                is_pinned: false,
                covers: p
                    .song_ids
                    .iter()
                    .filter_map(|id| store.songs.get(id).map(|s| s.item.thumbnail.clone()))
                    .filter(|t| !t.is_empty())
                    .take(4)
                    .collect(),
                cover: p.cover.clone(),
                description: p.description.clone(),
                device_name: Some(p.device_name.clone()),
                device_id: Some(p.device_id.clone()),
                in_my_playlists: store.shown_mirrored.contains(&p.id),
            })
            .collect();

        // on repeat is 3 or more plays in the last 14 days
        let since_14d = now - 14 * 86_400_000;
        let mut counts_14d: HashMap<&str, usize> = HashMap::new();
        for ev in &store.events {
            if ev.played_at >= since_14d {
                *counts_14d.entry(&ev.song_id).or_insert(0) += 1;
            }
        }
        let on_repeat = counts_14d
            .into_iter()
            .filter(|(_, c)| *c >= 3)
            .max_by_key(|(_, c)| *c)
            .and_then(|(id, _)| store.songs.get(id).map(|s| s.item.clone()));

        // forgotten favourites are songs played 3 or more times but not in the last 21 days
        let cutoff_21d = now - 21 * 86_400_000;
        let mut forgotten: Vec<&LibrarySong> = store
            .songs
            .values()
            .filter(|s| {
                s.play_count >= 3
                    && s.last_played_at
                        .map(|t| t < cutoff_21d)
                        .unwrap_or(false)
            })
            .collect();
        forgotten.sort_by(|a, b| b.play_count.cmp(&a.play_count));
        let forgotten_favorites: Vec<SongItem> = forgotten
            .into_iter()
            .take(5)
            .map(|s| s.item.clone())
            .collect();

        // the gacha pool, the 80 most recent and 80 liked songs with no repeats
        let mut seen = HashSet::new();
        let mut gacha_pool = Vec::new();
        for s in recent_songs.iter().take(80).chain(liked_songs.iter().take(80)) {
            if seen.insert(s.id.clone()) {
                gacha_pool.push(s.clone());
            }
        }

        // the month recap
        let local_now = Local::now();
        let start_of_month = Local
            .with_ymd_and_hms(local_now.year(), local_now.month(), 1, 0, 0, 0)
            .single()
            .map(|dt| dt.timestamp_millis())
            .unwrap_or(0);
        let month_names = [
            "JANUARY",
            "FEBRUARY",
            "MARCH",
            "APRIL",
            "MAY",
            "JUNE",
            "JULY",
            "AUGUST",
            "SEPTEMBER",
            "OCTOBER",
            "NOVEMBER",
            "DECEMBER",
        ];
        let month_idx = (local_now.month0() as usize).min(11);
        let month_label = format!("{} {}", month_names[month_idx], local_now.year());

        let mut month_counts: HashMap<String, usize> = HashMap::new();
        let mut total_plays = 0usize;
        // what was really heard where some device said, the song's length where nobody did
        let mut total_ms = 0i64;
        for ev in &store.events {
            if ev.played_at >= start_of_month {
                *month_counts.entry(ev.song_id.clone()).or_insert(0) += 1;
                total_plays += 1;
                total_ms += if ev.play_time > 0 {
                    ev.play_time
                } else {
                    store.songs.get(&ev.song_id).and_then(|s| s.item.duration).unwrap_or(200).max(0) * 1000
                };
            }
        }

        let mut top_songs: Vec<TopSongEntry> = month_counts
            .iter()
            .filter_map(|(id, &plays)| {
                store.songs.get(id).map(|s| TopSongEntry {
                    song: s.item.clone(),
                    plays,
                })
            })
            .collect();
        top_songs.sort_by(|a, b| b.plays.cmp(&a.plays));

        let mut artist_plays: HashMap<String, (Option<String>, usize)> = HashMap::new();
        for (id, &plays) in &month_counts {
            if let Some(s) = store.songs.get(id) {
                for artist in s.item.artists.iter().take(2) {
                    let entry = artist_plays
                        .entry(artist.name.clone())
                        .or_insert((artist.id.clone(), 0));
                    if entry.0.is_none() && artist.id.is_some() {
                        entry.0 = artist.id.clone();
                    }
                    entry.1 += plays;
                }
            }
        }

        let mut top_artists: Vec<TopArtistEntry> = artist_plays
            .into_iter()
            .map(|(name, (id, plays))| TopArtistEntry { name, id, plays })
            .collect();
        top_artists.sort_by(|a, b| b.plays.cmp(&a.plays));
        top_songs.truncate(20);
        top_artists.truncate(10);

        let recap = MonthRecap {
            month_label,
            plays: total_plays,
            minutes: (total_ms / 60_000) as usize,
            top_songs,
            top_artists,
        };

        LibrarySnapshot {
            liked_ids,
            liked_songs,
            recent_songs,
            playlists,
            on_repeat,
            forgotten_favorites,
            gacha_pool,
            recap,
            device_playlists,
            lyrics_offsets: store.lyrics_offsets.clone(),
        }
    }

    // saves or clears a per-song lyrics timing offset in milliseconds
    pub async fn set_lyrics_offset(&self, song_id: &str, offset_ms: i32) {
        let clamped = offset_ms.clamp(-15_000, 15_000);
        let mut store = self.data.write().await;
        if clamped == 0 {
            store.lyrics_offsets.remove(song_id);
        } else {
            store.lyrics_offsets.insert(song_id.to_string(), clamped);
        }
        self.save(&store).await;
    }

    pub async fn songs_by_ids(&self, ids: &[String]) -> Vec<SongItem> {
        let store = self.data.read().await;
        ids.iter()
            .filter_map(|id| store.songs.get(id).map(|s| s.item.clone()))
            .collect()
    }

    // resolves a local or mirrored playlist to its title, cover choice, and songs for the collection page
    // a playlist's name, cover, description and songs, for its page
    pub async fn playlist_songs(&self, id: &str) -> Option<(String, Option<String>, Option<String>, Vec<SongItem>)> {
        let store = self.data.read().await;
        if let Some(p) = store.playlists.iter().find(|p| p.id == id) {
            let songs = p
                .song_ids
                .iter()
                .filter_map(|sid| store.songs.get(sid).map(|s| s.item.clone()))
                .collect();
            return Some((p.name.clone(), p.cover.clone(), p.description.clone(), songs));
        }
        if let Some(p) = store.mirrored.iter().find(|p| p.id == id) {
            let songs = p
                .song_ids
                .iter()
                .filter_map(|sid| store.songs.get(sid).map(|s| s.item.clone()))
                .collect();
            return Some((p.name.clone(), p.cover.clone(), p.description.clone(), songs));
        }
        None
    }
}

const DAY_MS: i64 = 86_400_000;
const MAX_EVENTS: usize = 50_000;
const MAX_SYNC_COVER_BYTES: usize = 512 * 1024;

// encodes a local playlist cover file as a data URI for portable sync and backups
pub fn cover_as_data_uri(cover: &str) -> Option<String> {
    use base64::Engine;
    let path = Path::new(cover);
    if !path.is_absolute() || !path.is_file() {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_SYNC_COVER_BYTES {
        return None;
    }
    let mime = match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        _ => "image/jpeg",
    };
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Some(format!("data:{mime};base64,{encoded}"))
}

// decodes a base64 data URI back into image bytes and extension
pub fn decode_data_uri(uri: &str) -> Option<(Vec<u8>, &'static str)> {
    use base64::Engine;
    let rest = uri.strip_prefix("data:")?;
    let (meta, body) = rest.split_once(";base64,")?;
    let ext = match meta {
        "image/png" => "png",
        "image/webp" => "webp",
        _ => "jpg",
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(body.trim()).ok()?;
    (!bytes.is_empty() && bytes.len() <= 2 * 1024 * 1024).then_some((bytes, ext))
}

// a fresh id for a playlist about to be made
pub fn new_playlist_id() -> String {
    Uuid::new_v4().to_string()
}

// the newest skips kept across launches, the same as the phone
const MAX_SKIPS: usize = 200;

// a song left in its first 30 seconds and before its halfway point, not counting one never heard or a short intro (ListeningSignals.onTrackLeft)
fn is_skip(song: &SongItem, listened_ms: i64) -> bool {
    let duration_ms = song.duration.unwrap_or(0) * 1000;
    if listened_ms < 300 || (1..40_000).contains(&duration_ms) {
        return false;
    }
    listened_ms < 30_000 && (duration_ms <= 0 || listened_ms < duration_ms / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_early_leave_counts_as_a_skip() {
        let song = |secs: i64| SongItem {
            id: "s".into(),
            title: "Song".into(),
            artists: vec![],
            album: None,
            duration: Some(secs),
            thumbnail: String::new(),
            explicit: false,
            music_video_type: None,
            source: None,
        };
        assert!(is_skip(&song(200), 8_000));
        assert!(!is_skip(&song(200), 100));
        assert!(!is_skip(&song(200), 45_000));
        assert!(!is_skip(&song(30), 8_000));
        assert!(!is_skip(&song(50), 28_000));
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mochy-lib-test-{tag}-{}", Uuid::new_v4()));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[tokio::test]
    async fn a_device_playlist_stays_in_my_playlists_across_syncs() {
        let dir = temp_dir("shown-mirrored");
        let path = dir.join("Library.json");
        let lib = Library::open(path.clone());
        let song = SongItem {
            id: "s1".into(),
            title: "Song".into(),
            artists: vec![],
            album: None,
            duration: Some(180),
            thumbnail: String::new(),
            explicit: false,
            music_video_type: None,
            source: None,
        };
        let remote = || RemoteLibrary {
            songs: HashMap::from([("s1".to_string(), song.clone())]),
            playlists: vec![RemotePlaylist { id: "gym".into(), name: "Gym".into(), song_ids: vec!["s1".into()], cover: None, description: None, cover_bytes: None }],
            ..RemoteLibrary::default()
        };
        lib.apply_remote("phone", "Pixel", remote(), 0).await;
        let id = "link:phone:gym";
        assert!(!lib.snapshot().await.device_playlists[0].in_my_playlists);

        assert!(lib.toggle_in_my_playlists(id).await);
        lib.apply_remote("phone", "Pixel", remote(), 1).await;
        assert!(lib.snapshot().await.device_playlists[0].in_my_playlists, "a sync replaces the mirrors but keeps the choice");
        assert!(Library::open(path.clone()).snapshot().await.device_playlists[0].in_my_playlists, "the choice is saved");

        assert!(!lib.toggle_in_my_playlists(id).await);
        assert!(!lib.snapshot().await.device_playlists[0].in_my_playlists);

        lib.toggle_in_my_playlists(id).await;
        lib.forget_device("phone").await;
        lib.apply_remote("phone", "Pixel", remote(), 2).await;
        assert!(!lib.snapshot().await.device_playlists[0].in_my_playlists, "unpairing clears the device's choices");
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn old_library_without_cover_loads_and_preserves_unknown_fields() {
        let dir = temp_dir("compat");
        let path = dir.join("Library.json");
        let legacy = serde_json::json!({
            "playlists": [{
                "id": "p1",
                "name": "Late night",
                "createdAt": 100,
                "songIds": [],
                "isPinned": true,
                "futureTag": "keep-me"
            }],
            "futureTopLevel": 42
        });
        fs::write(&path, serde_json::to_string_pretty(&legacy).unwrap()).unwrap();

        let lib = Library::open(path.clone());
        let snap = lib.snapshot().await;
        assert_eq!(snap.playlists.len(), 1);
        assert_eq!(snap.playlists[0].cover, None);

        assert!(lib.set_playlist_cover("p1", Some("bl".into())).await);
        let reloaded = Library::open(path.clone());
        let snap2 = reloaded.snapshot().await;
        assert_eq!(snap2.playlists[0].cover.as_deref(), Some("bl"));

        let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["futureTopLevel"], 42);
        assert_eq!(saved["playlists"][0]["futureTag"], "keep-me");
        assert_eq!(saved["playlists"][0]["cover"], "bl");

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn clearing_or_replacing_cover_cleans_up_managed_file() {
        let dir = temp_dir("cleanup");
        let path = dir.join("Library.json");
        let lib = Library::open(path.clone());
        let created = lib.create_playlist(new_playlist_id(), "Road trip".into(), None, None).await;

        let covers = lib.covers_dir();
        fs::create_dir_all(&covers).unwrap();
        let first = covers.join("img.first.jpg");
        let second = covers.join("img.second.jpg");
        fs::write(&first, b"a").unwrap();
        fs::write(&second, b"b").unwrap();

        assert!(lib.set_playlist_cover(&created.id, Some(first.to_string_lossy().into_owned())).await);
        assert!(first.exists());

        assert!(lib.set_playlist_cover(&created.id, Some(second.to_string_lossy().into_owned())).await);
        assert!(!first.exists());
        assert!(second.exists());

        assert!(lib.set_playlist_cover(&created.id, None).await);
        assert!(!second.exists());
        let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(saved["playlists"][0].get("cover").is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    fn yt_song(id: &str, secs: i64) -> SongItem {
        SongItem {
            id: id.into(),
            title: format!("Song {id}"),
            artists: vec![],
            album: None,
            duration: Some(secs),
            thumbnail: String::new(),
            explicit: false,
            music_video_type: None,
            source: None,
        }
    }

    #[tokio::test]
    async fn a_listen_goes_out_at_the_moment_its_play_was_counted() {
        let dir = temp_dir("listen");
        let lib = Library::open(dir.join("Library.json"));
        let at = Library::now_ms() - 120_000;
        lib.record_play(yt_song("a", 200), at).await;
        lib.record_listen(yt_song("a", 200), at, 95_000).await;
        // a checkpoint that lost the race with the song's end doesn't count it twice
        lib.record_listen(yt_song("a", 200), at, 95_000).await;
        let (entries, _, _) = lib.journal_since(0).await;
        assert_eq!(entries.len(), 1);
        assert_eq!((entries[0].at, entries[0].play_time), (at, 95_000));
        let store = lib.data.read().await;
        assert_eq!(store.events.len(), 1);
        assert_eq!(store.events[0].play_time, 95_000);
        assert_eq!(store.songs["a"].listened_ms, 95_000);
        drop(store);
        // the same play coming back from the phone is the one already here
        let remote = RemoteLibrary { events: vec![("a".into(), at, 95_000)], ..Default::default() };
        lib.apply_remote("phone", "Phone", remote, 1).await;
        assert_eq!(lib.data.read().await.events.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_song_cut_off_by_quitting_is_counted_next_time() {
        let dir = temp_dir("pending");
        let path = dir.join("Library.json");
        let at = Library::now_ms() - 60_000;
        {
            let lib = Library::open(path.clone());
            lib.record_play(yt_song("b", 240), at).await;
            lib.checkpoint_listen(&PendingListen { song: yt_song("b", 240), started_at: at, listened_ms: 60_000 });
        }
        let lib = Library::open(path);
        lib.finish_pending_listen().await;
        let (entries, _, _) = lib.journal_since(0).await;
        assert_eq!(entries.len(), 1);
        assert_eq!((entries[0].song_id.as_str(), entries[0].at, entries[0].play_time), ("b", at, 60_000));
        assert!(!dir.join("PendingListen.json").exists());
        // nothing left over to count again
        lib.finish_pending_listen().await;
        assert_eq!(lib.journal_since(0).await.0.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_recap_counts_time_really_heard() {
        let dir = temp_dir("recap");
        let lib = Library::open(dir.join("Library.json"));
        let now = Library::now_ms();
        let remote = RemoteLibrary {
            songs: [("c".to_string(), yt_song("c", 300)), ("d".to_string(), yt_song("d", 180))].into_iter().collect(),
            // one play heard for two minutes, one with no time said, which falls back to the song's three minutes
            events: vec![("c".into(), now - 1_000, 120_000), ("d".into(), now - 2_000, 0)],
            ..Default::default()
        };
        lib.apply_remote("phone", "Phone", remote, 0).await;
        let recap = lib.snapshot().await.recap;
        // start of month could fall between the two, only check when both are in it
        if recap.plays == 2 {
            assert_eq!(recap.minutes, 5);
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
