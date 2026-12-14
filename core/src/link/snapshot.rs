// reads a phone's library (its whole room database, gzipped) into this app's terms, and writes this app's changes back as rows that database takes

use crate::library::{cover_as_data_uri, decode_data_uri, JournalEntry, LocalPlaylist, RemoteLibrary, RemotePlaylist};
use crate::youtube::models::{AlbumRef, ArtistRef, SongItem};
use base64::Engine;
use chrono::{DateTime, Local, Offset, TimeZone};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;

pub fn gunzip(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(bytes).read_to_end(&mut out)?;
    Ok(out)
}

fn web_url(url: Option<String>) -> String {
    url.filter(|u| u.starts_with("http://") || u.starts_with("https://")).unwrap_or_default()
}

// normalizes both short style keys (gt/gb/bl/bd) and Android PlaylistCoverStyle enum names
pub fn normalize_cover_style(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "gt" | "gradienttop" | "gradient_top" | "gradient-top" => Some("gt"),
        "gb" | "gradientbottom" | "gradient_bottom" | "gradient-bottom" => Some("gb"),
        "bl" | "bloom" => Some("bl"),
        "bd" | "backdrop" => Some("bd"),
        _ => None,
    }
}

fn playlist_cover_from_raw(raw: Option<String>, device_id: &str, pid: &str) -> Option<String> {
    let s = raw?.trim().to_string();
    if s.is_empty() {
        return None;
    }
    if let Some(style) = normalize_cover_style(&s) {
        return Some(style.to_string());
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        return Some(s);
    }
    // phone-local custom playlist cover path/URI -> resolved over LAN or extracted from backup zip
    Some(format!("link-playlist-art:{}:{}", device_id, pid))
}

// the phone keeps a play's time as its wall clock read as if it were utc (room's LocalDateTime converter turns LocalDateTime.now() into millis at ZoneOffset.UTC),
// so east of greenwich its plays look hours in the future here and this computer's plays land hours early there; both ends sit in the same timezone, so this computer's offset puts it right
pub fn phone_to_utc(ms: i64) -> i64 {
    let Some(naive) = DateTime::from_timestamp_millis(ms).map(|d| d.naive_utc()) else { return ms };
    match Local.from_local_datetime(&naive).earliest() {
        Some(local) => local.timestamp_millis(),
        // a wall clock time skipped when the clocks went forward, the offset just after it is close enough
        None => ms - Local.offset_from_utc_datetime(&naive).fix().local_minus_utc() as i64 * 1000,
    }
}

// a play from here written the way the phone writes its own
pub fn utc_to_phone(ms: i64) -> i64 {
    match Local.timestamp_millis_opt(ms).single() {
        Some(local) => local.naive_local().and_utc().timestamp_millis(),
        None => ms,
    }
}

// only youtube's own ids open a page here, a phone's made-up artist and album ids don't
fn channel_id(id: String) -> Option<String> {
    (id.starts_with("UC") || id.starts_with("MPLA")).then_some(id)
}

// reads what the desktop shows from a phone's library, every song (for its files), likes, playlists and recent plays
pub fn read(path: &Path, device_id: &str, events_since: i64) -> rusqlite::Result<RemoteLibrary> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    let mut remote = RemoteLibrary::default();

    let mut artists: HashMap<String, Vec<ArtistRef>> = HashMap::new();
    if let Ok(mut stmt) = db.prepare(
        "SELECT m.songId, a.id, a.name FROM song_artist_map m JOIN artist a ON a.id = m.artistId ORDER BY m.songId, m.position",
    ) {
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
        for (song, id, name) in rows.flatten() {
            artists.entry(song).or_default().push(ArtistRef { name, id: channel_id(id) });
        }
    }

    let mut stmt = db.prepare(
        "SELECT id, title, duration, thumbnailUrl, albumId, albumName, explicit, liked, likedDate, isLocal FROM song",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<i64>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<i64>>(6)?,
            r.get::<_, Option<i64>>(7)?,
            r.get::<_, Option<i64>>(8)?,
            r.get::<_, Option<i64>>(9)?,
        ))
    })?;
    for (id, title, duration, thumb, album_id, album_name, explicit, liked, liked_date, is_local) in rows.flatten() {
        // a song that only exists as a file on the phone can only ever play from the phone
        let phone_only = is_local.unwrap_or(0) != 0 || id.starts_with("LOCAL_");
        let song = SongItem {
            id: id.clone(),
            title,
            artists: artists.remove(&id).unwrap_or_default(),
            album: match (album_id, album_name) {
                (Some(aid), Some(name)) if aid.starts_with("MPRE") => Some(AlbumRef { name, id: aid }),
                (_, Some(name)) if !name.is_empty() => Some(AlbumRef { name, id: String::new() }),
                _ => None,
            },
            duration: duration.filter(|d| *d > 0),
            // a phone's own file has its cover inside it, so the phone is asked for that picture instead
            thumbnail: match web_url(thumb) {
                url if url.is_empty() && phone_only => format!("link-art:{}:{}", device_id, id),
                url => url,
            },
            explicit: explicit.unwrap_or(0) != 0,
            music_video_type: None,
            source: phone_only.then(|| format!("link:{}", device_id)),
        };
        if liked.unwrap_or(0) != 0 {
            remote.liked.push((id.clone(), liked_date.unwrap_or(0)));
        }
        remote.known.insert(id.clone());
        remote.songs.insert(id, song);
    }
    drop(stmt);

    // probe playlist table columns so older and newer phone Room schemas both read cover & description cleanly
    let mut playlist_cols: HashSet<String> = HashSet::new();
    if let Ok(mut stmt) = db.prepare("PRAGMA table_info(playlist)") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) {
            playlist_cols.extend(rows.flatten());
        }
    }
    let pick_col = |candidates: &[&'static str]| -> Option<&'static str> {
        candidates.iter().copied().find(|c| playlist_cols.contains(*c))
    };
    let cover_col = pick_col(&["cover", "customCover", "coverStyle", "thumbnailUrl", "backgroundImageUrl"]);
    let style_col = pick_col(&["coverStyle", "cover_style"]);
    let desc_col = pick_col(&["description", "about"]);
    let cover_expr = cover_col.unwrap_or("NULL");
    let style_expr = style_col.unwrap_or("NULL");
    let desc_expr = desc_col.unwrap_or("NULL");
    let sql = format!("SELECT id, name, {cover_expr}, {style_expr}, {desc_expr} FROM playlist ORDER BY name");

    let mut names: Vec<(String, String, Option<String>, Option<String>)> = Vec::new();
    if let Ok(mut stmt) = db.prepare(&sql) {
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })?;
        for (pid, name, cov, style, desc) in rows.flatten() {
            let cover = playlist_cover_from_raw(cov, device_id, &pid).or_else(|| playlist_cover_from_raw(style, device_id, &pid));
            let description = desc.map(|d| d.trim().to_string()).filter(|d| !d.is_empty());
            names.push((pid, name, cover, description));
        }
    }
    let mut members: HashMap<String, Vec<String>> = HashMap::new();
    if let Ok(mut stmt) = db.prepare("SELECT playlistId, songId FROM playlist_song_map ORDER BY playlistId, position") {
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for (pid, sid) in rows.flatten() {
            members.entry(pid).or_default().push(sid);
        }
    }
    for (pid, name, cover, description) in names {
        if let Some(ids) = members.remove(&pid) {
            remote.playlists.push(RemotePlaylist { id: pid, name, song_ids: ids, cover, description, cover_bytes: None });
        }
    }

    // events_since and the mark handed back stay on the phone's own clock, it's only ever compared with the phone's own column
    if let Ok(mut stmt) = db.prepare("SELECT songId, timestamp, playTime FROM event WHERE timestamp > ?1 ORDER BY timestamp DESC LIMIT 20000") {
        let rows = stmt.query_map([events_since], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<i64>>(2)?)))?;
        for (id, at, play_time) in rows.flatten() {
            remote.events_mark = Some(remote.events_mark.map_or(at, |m| m.max(at)));
            remote.events.push((id, phone_to_utc(at), play_time.unwrap_or(0).max(0)));
        }
    }
    Ok(remote)
}

// another computer's library, sent as plain json
pub fn read_json(value: &Value, device_id: &str) -> RemoteLibrary {
    let mut remote = RemoteLibrary::default();
    if let Some(songs) = value.get("songs").and_then(|s| s.as_array()) {
        for s in songs {
            if let Ok(mut song) = serde_json::from_value::<SongItem>(s.clone()) {
                if song.source.as_deref() == Some("local") {
                    song.source = Some(format!("link:{}", device_id));
                }
                remote.known.insert(song.id.clone());
                remote.songs.insert(song.id.clone(), song);
            }
        }
    }
    for l in value.get("liked").and_then(|v| v.as_array()).into_iter().flatten() {
        if let Some(id) = l.get("id").and_then(|v| v.as_str()) {
            remote.liked.push((id.to_string(), l.get("at").and_then(|v| v.as_i64()).unwrap_or(0)));
        }
    }
    for p in value.get("playlists").and_then(|v| v.as_array()).into_iter().flatten() {
        let ids: Vec<String> = p
            .get("songIds")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        if let (Some(id), Some(name)) = (p.get("id").and_then(|v| v.as_str()), p.get("name").and_then(|v| v.as_str())) {
            let raw_cover = p.get("cover").and_then(|v| v.as_str());
            let mut cover_bytes = raw_cover.and_then(decode_data_uri).map(|(b, _)| b);
            if cover_bytes.is_none() {
                cover_bytes = p
                    .get("coverData")
                    .and_then(|v| v.as_str())
                    .and_then(|b64| base64::engine::general_purpose::STANDARD.decode(b64).ok())
                    .filter(|b| !b.is_empty());
            }
            let cover = if cover_bytes.is_some() {
                None
            } else {
                playlist_cover_from_raw(raw_cover.map(str::to_string), device_id, id)
                    .or_else(|| playlist_cover_from_raw(p.get("coverStyle").and_then(|v| v.as_str()).map(str::to_string), device_id, id))
            };
            let description = p.get("description").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            remote.playlists.push(RemotePlaylist {
                id: id.to_string(),
                name: name.to_string(),
                song_ids: ids,
                cover,
                description,
                cover_bytes,
            });
        }
    }
    for e in value.get("events").and_then(|v| v.as_array()).into_iter().flatten() {
        if let (Some(id), Some(at)) = (e.get("songId").and_then(|v| v.as_str()), e.get("at").and_then(|v| v.as_i64())) {
            remote.events_mark = Some(remote.events_mark.map_or(at, |m| m.max(at)));
            remote.events.push((id.to_string(), at, e.get("playTime").and_then(|v| v.as_i64()).unwrap_or(0)));
        }
    }
    remote
}

// an artist with no youtube id gets one made from its name, the way the phone makes its own
fn artist_row_id(artist: &ArtistRef) -> String {
    if let Some(id) = &artist.id {
        return id.clone();
    }
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in artist.name.to_lowercase().as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("LA{:014x}", hash & 0x00ff_ffff_ffff_ffff)
}

// the journal as the phone's changes endpoint takes it, plays, likes and whole playlists, with times on the wall clock when an android app reads it
pub fn changes_body(entries: &[JournalEntry], songs: &[(SongItem, Option<i64>)], extra_likes: &[(SongItem, i64)], playlists: &[(LocalPlaylist, Vec<SongItem>)], phone_clock: bool) -> Value {
    let now = chrono::Utc::now().timestamp_millis();
    let mut song_rows = Vec::new();
    let mut artist_rows = Vec::new();
    let mut map_rows = Vec::new();
    let mut seen_artists = HashSet::new();
    let mut add_song = |song: &SongItem, liked_at: Option<i64>| {
        // a song that lives on another device is already there or can't be made there
        if song.source.is_some() {
            return;
        }
        song_rows.push(json!({
            "id": song.id,
            "title": song.title,
            "duration": song.duration.unwrap_or(-1),
            "thumbnailUrl": if song.thumbnail.is_empty() { Value::Null } else { Value::String(song.thumbnail.clone()) },
            "albumId": song.album.as_ref().filter(|a| !a.id.is_empty()).map(|a| a.id.clone()),
            "albumName": song.album.as_ref().map(|a| a.name.clone()),
            "explicit": song.explicit as i64,
            "liked": liked_at.is_some() as i64,
            "likedDate": liked_at,
            "totalPlayTime": 0,
        }));
        for (position, artist) in song.artists.iter().enumerate() {
            let id = artist_row_id(artist);
            if seen_artists.insert(id.clone()) {
                artist_rows.push(json!({ "id": id, "name": artist.name, "lastUpdateTime": now, "isLocal": artist.id.is_none() as i64 }));
            }
            map_rows.push(json!({ "songId": song.id, "artistId": id, "position": position }));
        }
    };
    for (song, liked_at) in songs {
        add_song(song, *liked_at);
    }
    for (song, at) in extra_likes {
        add_song(song, Some(*at));
    }
    let mut listed = HashSet::new();
    for (_, list) in playlists {
        for song in list {
            if listed.insert(song.id.clone()) {
                add_song(song, None);
            }
        }
    }
    let lists: Vec<Value> = playlists
        .iter()
        .map(|(p, list)| {
            let mut obj = json!({
                "id": p.id,
                "name": p.name,
                "createdAt": p.created_at,
                "songIds": list.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
            });
            if let Some(desc) = &p.description {
                obj["description"] = json!(desc);
            }
            if let Some(cover) = &p.cover {
                if let Some(style) = normalize_cover_style(cover) {
                    obj["cover"] = json!(style);
                    obj["coverStyle"] = json!(style);
                } else if let Some(uri) = cover_as_data_uri(cover) {
                    obj["cover"] = json!(uri);
                    if let Some((_, b64)) = uri.split_once(";base64,") {
                        obj["coverData"] = json!(b64);
                    }
                } else if cover.starts_with("http://") || cover.starts_with("https://") {
                    obj["cover"] = json!(cover);
                }
            }
            obj
        })
        .collect();

    // the last word on each song decides whether it's liked or not
    let mut verdict: HashMap<&str, bool> = HashMap::new();
    let mut plays = Vec::new();
    for e in entries {
        match e.kind.as_str() {
            "like" => {
                verdict.insert(e.song_id.as_str(), true);
            }
            "unlike" => {
                verdict.insert(e.song_id.as_str(), false);
            }
            "play" => plays.push(json!({ "songId": e.song_id, "timestamp": if phone_clock { utc_to_phone(e.at) } else { e.at }, "playTime": e.play_time })),
            _ => {}
        }
    }
    let mut liked: Vec<&str> = verdict.iter().filter(|(_, v)| **v).map(|(k, _)| *k).collect();
    liked.extend(extra_likes.iter().map(|(s, _)| s.id.as_str()));
    liked.sort();
    liked.dedup();
    let unliked: Vec<&str> = verdict.iter().filter(|(_, v)| !**v).map(|(k, _)| *k).collect();

    json!({
        "rows": { "song": song_rows, "artist": artist_rows, "song_artist_map": map_rows },
        "plays": plays,
        "liked": liked,
        "unliked": unliked,
        "added": [],
        "removed": [],
        "playlists": lists,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str) -> SongItem {
        SongItem {
            id: id.into(),
            title: format!("Song {id}"),
            artists: vec![ArtistRef { name: "A".into(), id: Some("UCx".into()) }, ArtistRef { name: "B".into(), id: None }],
            album: None,
            duration: Some(200),
            thumbnail: "https://x/y.jpg".into(),
            explicit: false,
            music_video_type: None,
            source: None,
        }
    }

    #[test]
    fn phone_clock_round_trips() {
        let now = chrono::Utc::now().timestamp_millis();
        for at in [now, now - 40 * 86_400_000, 1_700_000_000_123] {
            assert_eq!(phone_to_utc(utc_to_phone(at)), at);
            // the phone's number is this computer's wall clock, so it's off by exactly the local offset then
            let offset = Local.timestamp_millis_opt(at).unwrap().offset().fix().local_minus_utc() as i64 * 1000;
            assert_eq!(utc_to_phone(at) - at, offset);
        }
    }

    #[test]
    fn plays_for_a_phone_go_on_its_clock() {
        let at = 1_700_000_000_000;
        let entries = vec![JournalEntry { seq: 1, kind: "play".into(), song_id: "a".into(), at, play_time: 90_000 }];
        let phone = changes_body(&entries, &[], &[], &[], true);
        let desk = changes_body(&entries, &[], &[], &[], false);
        assert_eq!(phone["plays"][0]["timestamp"], json!(utc_to_phone(at)));
        assert_eq!(desk["plays"][0]["timestamp"], json!(at));
    }

    #[test]
    fn last_word_wins_and_rows_follow() {
        let entries = vec![
            JournalEntry { seq: 1, kind: "like".into(), song_id: "a".into(), at: 1, play_time: 0 },
            JournalEntry { seq: 2, kind: "like".into(), song_id: "b".into(), at: 2, play_time: 0 },
            JournalEntry { seq: 3, kind: "unlike".into(), song_id: "b".into(), at: 3, play_time: 0 },
            JournalEntry { seq: 4, kind: "play".into(), song_id: "a".into(), at: 4, play_time: 200_000 },
        ];
        let body = changes_body(&entries, &[(song("a"), Some(1)), (song("b"), None)], &[], &[], false);
        assert_eq!(body["liked"], json!(["a"]));
        assert_eq!(body["unliked"], json!(["b"]));
        assert_eq!(body["plays"][0]["playTime"], json!(200_000));
        assert_eq!(body["rows"]["song"].as_array().unwrap().len(), 2);
        // one row per artist, however many songs share it
        assert_eq!(body["rows"]["artist"].as_array().unwrap().len(), 2);
        assert_eq!(body["rows"]["song_artist_map"].as_array().unwrap().len(), 4);
        assert!(body["rows"]["artist"][1]["id"].as_str().unwrap().starts_with("LA"));
    }

    #[test]
    fn reads_a_phone_database() {
        let dir = std::env::temp_dir().join(format!("mochy-snap-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("lib.db");
        let _ = std::fs::remove_file(&path);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE song (id TEXT PRIMARY KEY, title TEXT NOT NULL, duration INTEGER NOT NULL, thumbnailUrl TEXT, albumId TEXT, albumName TEXT,
               explicit INTEGER NOT NULL DEFAULT 0, liked INTEGER NOT NULL, likedDate INTEGER, totalPlayTime INTEGER NOT NULL, isLocal INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE artist (id TEXT PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE song_artist_map (songId TEXT, artistId TEXT, position INTEGER);
             CREATE TABLE playlist (id TEXT PRIMARY KEY, name TEXT NOT NULL, cover TEXT, description TEXT);
             CREATE TABLE playlist_song_map (id INTEGER PRIMARY KEY, playlistId TEXT, songId TEXT, position INTEGER);
             CREATE TABLE event (id INTEGER PRIMARY KEY, songId TEXT, timestamp INTEGER, playTime INTEGER);
             INSERT INTO song VALUES ('yt1','One',180,'https://i/1.jpg','MPREb1','Album',0,1,1000,0,0);
             INSERT INTO song VALUES ('LOCAL_9','Flac Song',240,'content://x',NULL,NULL,0,0,NULL,0,1);
             INSERT INTO artist VALUES ('UCa','Artist A');
             INSERT INTO song_artist_map VALUES ('yt1','UCa',0);
             INSERT INTO playlist VALUES ('p1','Road','Bloom','Night drive');
             INSERT INTO playlist_song_map VALUES (1,'p1','LOCAL_9',0);
             INSERT INTO event VALUES (1,'yt1',5000,1000);",
        )
        .unwrap();
        drop(db);
        let remote = read(&path, "dev", 0).unwrap();
        assert_eq!(remote.liked, vec![("yt1".to_string(), 1000)]);
        assert_eq!(remote.songs["yt1"].artists[0].id.as_deref(), Some("UCa"));
        assert_eq!(remote.songs["LOCAL_9"].source.as_deref(), Some("link:dev"));
        assert_eq!(remote.songs["LOCAL_9"].thumbnail, "link-art:dev:LOCAL_9");
        assert_eq!(
            remote.playlists,
            vec![RemotePlaylist {
                id: "p1".to_string(),
                name: "Road".to_string(),
                song_ids: vec!["LOCAL_9".to_string()],
                cover: Some("bl".to_string()),
                description: Some("Night drive".to_string()),
                cover_bytes: None,
            }]
        );
        assert_eq!(remote.events, vec![("yt1".to_string(), phone_to_utc(5000), 1000)]);
        // the mark stays on the phone's clock, the time it hands over is this computer's
        assert_eq!(remote.events_mark, Some(5000));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
