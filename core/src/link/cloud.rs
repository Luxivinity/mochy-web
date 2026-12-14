// the backup cloud a paired phone handed over, so this computer and the phone keep in step through it while they're apart

use base64::Engine;
use ring::{aead, hmac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use std::time::Duration;

const FOLDER: &str = "Mochy%20Backups/";
const DROPBOX_API: &str = "https://api.dropboxapi.com/2";
const DROPBOX_CONTENT: &str = "https://content.dropboxapi.com/2";
// a dropbox login is renewed a little before it runs out
const RENEW_EARLY_MS: i64 = 5 * 60_000;
const SEAL_LABEL: &[u8] = b"mochy-seal-v1";
const SEAL_NONCE: usize = 12;

// the phone's backup cloud, as it sent it, and which phone that was
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudAccount {
    pub kind: String,
    #[serde(default)]
    pub server_url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub app_key: String,
    // the phone's own backups run on a timer, and this computer's uploads go on the same one
    #[serde(default)]
    pub auto: bool,
    #[serde(default)]
    pub every_minutes: i64,
    // how the phone names its backups, its model made safe for a file name
    #[serde(default)]
    pub phone: String,
    // the paired phone that handed it over
    #[serde(default)]
    pub from: String,
}

impl CloudAccount {
    pub fn every_ms(&self) -> i64 {
        self.every_minutes.max(30) * 60_000
    }
}

// one file in mochy's folder in the cloud
#[derive(Clone, Debug)]
pub struct CloudFile {
    pub id: String,
    pub name: String,
}

// opens what the phone sealed with the key the two share, none when it was sealed for someone else or tampered with
pub fn open_sealed(key: &str, sealed: &str) -> Option<Value> {
    let raw = base64::engine::general_purpose::STANDARD.decode(sealed).ok()?;
    if raw.len() <= SEAL_NONCE {
        return None;
    }
    let lock = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes()), SEAL_LABEL);
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, lock.as_ref()).ok()?);
    let (nonce, body) = raw.split_at(SEAL_NONCE);
    let nonce = aead::Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut body = body.to_vec();
    let plain = key.open_in_place(nonce, aead::Aad::empty(), &mut body).ok()?;
    serde_json::from_slice(plain).ok()
}

// what to do with the cloud, listing, fetching, putting and dropping files in mochy's folder there
pub struct Cloud<'a> {
    pub account: &'a mut CloudAccount,
    pub client: &'a reqwest::Client,
}

impl Cloud<'_> {
    pub async fn list(&mut self) -> Result<Vec<CloudFile>, String> {
        match self.account.kind.as_str() {
            "WebDav" => self.dav_list().await,
            "Dropbox" => self.dropbox_list().await,
            other => Err(format!("{other} isn't a cloud this computer can use")),
        }
    }

    pub async fn download(&mut self, file: &CloudFile) -> Result<Vec<u8>, String> {
        let request = match self.account.kind.as_str() {
            "WebDav" => self.dav(reqwest::Method::GET, &file.id)?,
            _ => {
                let token = self.dropbox_token().await?;
                self.client
                    .post(format!("{DROPBOX_CONTENT}/files/download"))
                    .bearer_auth(token)
                    .header("Dropbox-API-Arg", serde_json::json!({ "path": file.id }).to_string())
            }
        };
        let answer = request.timeout(Duration::from_secs(300)).send().await.map_err(|e| e.to_string())?;
        if !answer.status().is_success() {
            return Err(format!("the cloud said {}", answer.status().as_u16()));
        }
        answer.bytes().await.map(|b| b.to_vec()).map_err(|e| e.to_string())
    }

    pub async fn upload(&mut self, name: &str, bytes: Vec<u8>) -> Result<(), String> {
        let request = match self.account.kind.as_str() {
            "WebDav" => {
                // the folder may have been deleted on the server since the phone set it up
                let _ = self.dav(reqwest::Method::from_bytes(b"MKCOL").map_err(|e| e.to_string())?, "")?.send().await;
                self.dav(reqwest::Method::PUT, name)?.body(bytes)
            }
            _ => {
                let token = self.dropbox_token().await?;
                let arg = serde_json::json!({ "path": format!("/{name}"), "mode": "add", "autorename": true, "mute": true });
                self.client
                    .post(format!("{DROPBOX_CONTENT}/files/upload"))
                    .bearer_auth(token)
                    .header("Dropbox-API-Arg", arg.to_string())
                    .header("Content-Type", "application/octet-stream")
                    .body(bytes)
            }
        };
        let answer = request.timeout(Duration::from_secs(120)).send().await.map_err(|e| e.to_string())?;
        if answer.status().is_success() {
            Ok(())
        } else {
            Err(format!("the cloud said {}", answer.status().as_u16()))
        }
    }

    pub async fn delete(&mut self, file: &CloudFile) -> Result<(), String> {
        let request = match self.account.kind.as_str() {
            "WebDav" => self.dav(reqwest::Method::DELETE, &file.id)?,
            _ => {
                let token = self.dropbox_token().await?;
                self.client.post(format!("{DROPBOX_API}/files/delete_v2")).bearer_auth(token).json(&serde_json::json!({ "path": file.id }))
            }
        };
        request.send().await.map(|_| ()).map_err(|e| e.to_string())
    }

    // webdav

    fn dav(&self, method: reqwest::Method, name: &str) -> Result<reqwest::RequestBuilder, String> {
        let base = url::Url::parse(&self.account.server_url).map_err(|e| e.to_string())?;
        let folder = base.join(FOLDER).map_err(|e| e.to_string())?;
        let url = if name.is_empty() { folder } else { folder.join(name).map_err(|e| e.to_string())? };
        Ok(self.client.request(method, url).basic_auth(&self.account.username, Some(&self.account.password)).timeout(Duration::from_secs(30)))
    }

    async fn dav_list(&mut self) -> Result<Vec<CloudFile>, String> {
        let body = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/></d:prop></d:propfind>"#;
        let method = reqwest::Method::from_bytes(b"PROPFIND").map_err(|e| e.to_string())?;
        let answer = self.dav(method, "")?.header("Depth", "1").header("Content-Type", "application/xml").body(body).send().await.map_err(|e| e.to_string())?;
        if answer.status().as_u16() == 404 {
            return Ok(Vec::new());
        }
        if !answer.status().is_success() {
            return Err(format!("the cloud said {}", answer.status().as_u16()));
        }
        let xml = answer.text().await.map_err(|e| e.to_string())?;
        let doc = roxmltree::Document::parse(&xml).map_err(|e| e.to_string())?;
        let found = doc
            .descendants()
            .filter(|n| n.tag_name().name() == "response")
            // folders, the backups folder itself included, aren't files to fetch
            .filter(|r| !r.descendants().any(|n| n.tag_name().name() == "collection"))
            .filter_map(|r| r.descendants().find(|n| n.tag_name().name() == "href").and_then(|h| h.text()))
            .filter_map(|href| {
                let name = percent_decode(href.trim_end_matches('/').rsplit('/').next()?);
                (!name.is_empty()).then(|| CloudFile { id: name.clone(), name })
            })
            .collect();
        Ok(found)
    }

    // dropbox

    async fn dropbox_list(&mut self) -> Result<Vec<CloudFile>, String> {
        let mut found = Vec::new();
        let token = self.dropbox_token().await?;
        let mut page: Value = self.dropbox_rpc(&token, "files/list_folder", serde_json::json!({ "path": "" })).await?;
        loop {
            for entry in page.get("entries").and_then(|e| e.as_array()).into_iter().flatten() {
                if entry.get(".tag").and_then(|t| t.as_str()) != Some("file") {
                    continue;
                }
                if let (Some(id), Some(name)) = (entry.get("id").and_then(|v| v.as_str()), entry.get("name").and_then(|v| v.as_str())) {
                    found.push(CloudFile { id: id.into(), name: name.into() });
                }
            }
            if page.get("has_more").and_then(|v| v.as_bool()) != Some(true) {
                break;
            }
            let cursor = page.get("cursor").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            page = self.dropbox_rpc(&token, "files/list_folder/continue", serde_json::json!({ "cursor": cursor })).await?;
        }
        Ok(found)
    }

    async fn dropbox_rpc(&self, token: &str, path: &str, args: Value) -> Result<Value, String> {
        let answer = self.client.post(format!("{DROPBOX_API}/{path}")).bearer_auth(token).json(&args).timeout(Duration::from_secs(30)).send().await.map_err(|e| e.to_string())?;
        if !answer.status().is_success() {
            return Err(format!("dropbox said {}", answer.status().as_u16()));
        }
        answer.json().await.map_err(|e| e.to_string())
    }

    // the access token, renewed with the phone's refresh token when it's about to run out
    async fn dropbox_token(&mut self) -> Result<String, String> {
        let now = chrono::Utc::now().timestamp_millis();
        if self.account.expires_at == 0 || now < self.account.expires_at - RENEW_EARLY_MS {
            return Ok(self.account.access_token.clone());
        }
        let form = [("grant_type", "refresh_token"), ("refresh_token", self.account.refresh_token.as_str()), ("client_id", self.account.app_key.as_str())];
        let answer = self.client.post("https://api.dropboxapi.com/oauth2/token").form(&form).timeout(Duration::from_secs(30)).send().await.map_err(|e| e.to_string())?;
        if !answer.status().is_success() {
            return Err("dropbox wants the phone to sign in again".into());
        }
        let json: Value = answer.json().await.map_err(|e| e.to_string())?;
        let token = json.get("access_token").and_then(|v| v.as_str()).ok_or("dropbox sent no token")?.to_string();
        let lasts = json.get("expires_in").and_then(|v| v.as_i64()).unwrap_or(0);
        self.account.access_token = token.clone();
        self.account.expires_at = if lasts > 0 { now + lasts * 1000 } else { 0 };
        Ok(token)
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(&text[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// reads every stored or deflate-compressed file out of a zip via its central directory, bounded against zip bombs
pub fn zip_entries(zip: &[u8]) -> Option<Vec<(String, Vec<u8>)>> {
    const MAX_ENTRIES: usize = 4096;
    const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
    let u16_at = |at: usize| zip.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let u32_at = |at: usize| zip.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let end = (zip.len().saturating_sub(22 + 65_535)..=zip.len().checked_sub(22)?).rev().find(|&at| u32_at(at) == Some(0x0605_4b50))?;
    let count = u16_at(end + 10)?;
    if count > MAX_ENTRIES {
        return None;
    }
    let mut at = u32_at(end + 16)?;
    let mut out = Vec::with_capacity(count.min(64));
    let mut total = 0usize;
    for _ in 0..count {
        if u32_at(at)? != 0x0201_4b50 {
            return None;
        }
        let method = u16_at(at + 10)?;
        let packed = u32_at(at + 20)?;
        let name_len = u16_at(at + 28)?;
        let extra_len = u16_at(at + 30)?;
        let comment_len = u16_at(at + 32)?;
        let local = u32_at(at + 42)?;
        let name_bytes = zip.get(at + 46..at + 46 + name_len)?;
        let name = String::from_utf8_lossy(name_bytes).into_owned();
        if !name.ends_with('/') {
            let start = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
            let data = zip.get(start..start + packed)?;
            let decoded = match method {
                0 => Some(data.to_vec()),
                8 => {
                    let mut buf = Vec::new();
                    let limit = (MAX_TOTAL_BYTES.saturating_sub(total) + 1) as u64;
                    flate2::read::DeflateDecoder::new(data).take(limit).read_to_end(&mut buf).ok()?;
                    (buf.len() + total <= MAX_TOTAL_BYTES).then_some(buf)
                }
                _ => None,
            };
            if let Some(bytes) = decoded {
                total = total.saturating_add(bytes.len());
                if total > MAX_TOTAL_BYTES {
                    return None;
                }
                out.push((name, bytes));
            }
        }
        at += 46 + name_len + extra_len + comment_len;
    }
    Some(out)
}

// one file out of a zip, read through its central directory so sizes a streaming writer left out of the local headers don't matter
pub fn zip_entry(zip: &[u8], wanted: &str) -> Option<Vec<u8>> {
    let u16_at = |at: usize| zip.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let u32_at = |at: usize| zip.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    // the end record sits in the last 64 kb, behind at most a comment
    let end = (zip.len().saturating_sub(22 + 65_535)..=zip.len().checked_sub(22)?).rev().find(|&at| u32_at(at) == Some(0x0605_4b50))?;
    let count = u16_at(end + 10)?;
    let mut at = u32_at(end + 16)?;
    for _ in 0..count {
        if u32_at(at)? != 0x0201_4b50 {
            return None;
        }
        let method = u16_at(at + 10)?;
        let packed = u32_at(at + 20)?;
        let name_len = u16_at(at + 28)?;
        let extra_len = u16_at(at + 30)?;
        let comment_len = u16_at(at + 32)?;
        let local = u32_at(at + 42)?;
        let name = zip.get(at + 46..at + 46 + name_len)?;
        if name == wanted.as_bytes() {
            let start = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
            let data = zip.get(start..start + packed)?;
            return match method {
                0 => Some(data.to_vec()),
                8 => {
                    let mut out = Vec::new();
                    flate2::read::DeflateDecoder::new(data).read_to_end(&mut out).ok()?;
                    Some(out)
                }
                _ => None,
            };
        }
        at += 46 + name_len + extra_len + comment_len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_names_from_a_listing() {
        assert_eq!(percent_decode("mochy-backup-redmi%20note-20261205-101010.zip"), "mochy-backup-redmi note-20261205-101010.zip");
        assert_eq!(percent_decode("plain.json"), "plain.json");
    }

    #[test]
    fn finds_a_file_in_a_stored_zip() {
        // a zip with one stored file holding two letters, written by hand
        let mut zip = Vec::new();
        let name = b"a/b.txt";
        let data = b"hi";
        zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        zip.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        zip.extend_from_slice(&(data.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(data.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(name);
        zip.extend_from_slice(data);
        let central = zip.len();
        zip.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        zip.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        zip.extend_from_slice(&(data.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(data.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(name);
        let size = zip.len() - central;
        zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        zip.extend_from_slice(&[0, 0, 0, 0, 1, 0, 1, 0]);
        zip.extend_from_slice(&(size as u32).to_le_bytes());
        zip.extend_from_slice(&(central as u32).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(zip_entry(&zip, "a/b.txt").as_deref(), Some(&b"hi"[..]));
        assert_eq!(zip_entry(&zip, "nope"), None);
    }
}
