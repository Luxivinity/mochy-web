use crate::lyrics::models::{
    Lyrics, LyricsCandidate, LyricsOutcome, LyricsProvider, LyricsQuery, LyricsSync, Script,
};
use crate::lyrics::parser::LyricsParser;
use crate::lyrics::providers::{self, LyricsHTTP};
use crate::youtube::innertube::InnerTube;
use crate::youtube::models::WatchEndpoint;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, RwLock};

// caps cached lyrics so long listening sessions never hold hundreds of full provider payloads
const MAX_LYRICS_CACHE: usize = 24;
const MAX_CHOSEN_CACHE: usize = 64;

pub struct LyricsService {
    http: Arc<LyricsHTTP>,
    innertube: Arc<InnerTube>,
    cache: RwLock<HashMap<String, (LyricsOutcome, Instant)>>,
    chosen: RwLock<HashMap<String, (Lyrics, Instant)>>,
}

impl LyricsService {
    pub fn new(innertube: Arc<InnerTube>) -> Arc<Self> {
        let http = LyricsHTTP::with_client(innertube.http.clone());
        Arc::new(Self {
            http,
            innertube,
            cache: RwLock::new(HashMap::new()),
            chosen: RwLock::new(HashMap::new()),
        })
    }

    // order_first is the phone's override lyrics sorting, when off the source with the most features wins and the order only breaks ties
    pub async fn lyrics(
        &self,
        query: LyricsQuery,
        ordered_enabled: &[LyricsProvider],
        order_first: bool,
    ) -> LyricsOutcome {
        if let Some((picked, _)) = self.chosen.read().await.get(&query.video_id).cloned() {
            let candidates = self
                .cache
                .read()
                .await
                .get(&query.video_id)
                .map(|(c, _)| c.candidates.clone())
                .unwrap_or_default();
            return LyricsOutcome {
                best: Some(picked),
                candidates,
            };
        }

        if let Some((cached, _)) = self.cache.read().await.get(&query.video_id).cloned() {
            return cached;
        }

        let regular: Vec<LyricsProvider> = ordered_enabled
            .iter()
            .copied()
            .filter(|&p| p != LyricsProvider::YouTubeCaptions)
            .collect();
        let mut candidates = self
            .collect(&query, &regular, ordered_enabled, true)
            .await;
        let mut best = Self::pick_best(&candidates, &query, ordered_enabled.len(), order_first);

        if best.is_none() && ordered_enabled.contains(&LyricsProvider::YouTubeCaptions) {
            let cap = self
                .collect(
                    &query,
                    &[LyricsProvider::YouTubeCaptions],
                    ordered_enabled,
                    false,
                )
                .await;
            candidates.extend(cap);
            best = Self::pick_best(&candidates, &query, ordered_enabled.len(), order_first);
        }

        let outcome = LyricsOutcome {
            best: best.map(|b| b.lyrics),
            candidates,
        };
        if outcome.best.as_ref().map(|b| b.is_synced).unwrap_or(false) {
            let mut cache = self.cache.write().await;
            while cache.len() >= MAX_LYRICS_CACHE {
                let Some(oldest) = cache.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| k.clone()) else {
                    break;
                };
                cache.remove(&oldest);
            }
            cache.insert(query.video_id.clone(), (outcome.clone(), Instant::now()));
        }
        outcome
    }

    pub async fn all_candidates(
        &self,
        query: LyricsQuery,
        ordered_enabled: &[LyricsProvider],
    ) -> Vec<LyricsCandidate> {
        let candidates = self
            .collect(&query, ordered_enabled, ordered_enabled, false)
            .await;
        let mut cache = self.cache.write().await;
        if let Some((existing, at)) = cache.get_mut(&query.video_id) {
            existing.candidates = candidates.clone();
            *at = Instant::now();
        }
        candidates
    }

    pub async fn choose(&self, lyrics: Lyrics, video_id: &str) {
        let mut chosen = self.chosen.write().await;
        while chosen.len() >= MAX_CHOSEN_CACHE {
            let Some(oldest) = chosen.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| k.clone()) else {
                break;
            };
            chosen.remove(&oldest);
        }
        chosen.insert(video_id.to_string(), (lyrics, Instant::now()));
    }

    pub async fn forget(&self, video_id: &str) {
        self.cache.write().await.remove(video_id);
        self.chosen.write().await.remove(video_id);
    }

    pub async fn cache_len(&self) -> usize {
        self.cache.read().await.len()
    }

    pub async fn clear_cache(&self) -> usize {
        let mut cache = self.cache.write().await;
        let n = cache.len();
        cache.clear();
        n
    }

    async fn collect(
        &self,
        query: &LyricsQuery,
        providers: &[LyricsProvider],
        full_order: &[LyricsProvider],
        settle_early: bool,
    ) -> Vec<LyricsCandidate> {
        if providers.is_empty() {
            return Vec::new();
        }
        let (tx, mut rx) = mpsc::unbounded_channel::<Option<LyricsCandidate>>();
        let mut handles = Vec::new();

        for &provider in providers {
            let rank = full_order
                .iter()
                .position(|&p| p == provider)
                .unwrap_or(full_order.len());
            let q = query.clone();
            let http = self.http.clone();
            let it = self.innertube.clone();
            let tx_clone = tx.clone();
            handles.push(tokio::spawn(async move {
                let res = Self::ask(provider, &q, rank, &http, &it).await;
                let _ = tx_clone.send(res);
            }));
        }
        drop(tx);

        let mut found = Vec::new();
        let mut pending = providers.len();
        let deadline = tokio::time::sleep(Duration::from_secs(if settle_early { 9 } else { 14 }));
        tokio::pin!(deadline);

        let mut settle_timer: Option<std::pin::Pin<Box<tokio::time::Sleep>>> = None;

        loop {
            tokio::select! {
                _ = &mut deadline => {
                    break;
                }
                _ = async {
                    if let Some(ref mut timer) = settle_timer {
                        timer.as_mut().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    break;
                }
                maybe_msg = rx.recv() => {
                    let Some(candidate_opt) = maybe_msg else {
                        break;
                    };
                    pending = pending.saturating_sub(1);
                    if let Some(candidate) = candidate_opt {
                        let is_good_word = candidate.lyrics.sync == LyricsSync::Word && !candidate.provider.is_chinese();
                        found.push(candidate);
                        if settle_early && settle_timer.is_none() {
                            if is_good_word {
                                // give richer ttml providers (duet + backing + x-roman) enough grace time to arrive before picking
                                settle_timer = Some(Box::pin(tokio::time::sleep(Duration::from_millis(2400))));
                            } else if found.len() == 1 {
                                settle_timer = Some(Box::pin(tokio::time::sleep(Duration::from_secs(4))));
                            }
                        }
                    }
                    if pending == 0 {
                        break;
                    }
                }
            }
        }

        for h in handles {
            h.abort();
        }

        found
    }

    async fn ask(
        provider: LyricsProvider,
        query: &LyricsQuery,
        order: usize,
        http: &Arc<LyricsHTTP>,
        innertube: &Arc<InnerTube>,
    ) -> Option<LyricsCandidate> {
        let raw = match provider {
            LyricsProvider::BetterLyrics => providers::better_lyrics(http, query).await,
            LyricsProvider::Unison => providers::unison_lyrics(http, query).await,
            LyricsProvider::LrcRed => providers::lrcred_lyrics(http, query).await,
            LyricsProvider::YouLyPlus => providers::youlyplus_lyrics(http, query).await,
            LyricsProvider::SimpMusic => providers::simpmusic_lyrics(http, query).await,
            LyricsProvider::LrcLib => providers::lrclib_lyrics(http, query).await,
            LyricsProvider::Deezer => providers::deezer_lyrics(http, query).await,
            LyricsProvider::YouTubeSubtitle => innertube
                .subtitle_lyrics(&query.video_id)
                .await
                .ok()
                .flatten(),
            LyricsProvider::YouTubeMusic => {
                let mut browse_id = query.lyrics_browse_id.clone();
                if browse_id.is_none() {
                    browse_id = innertube
                        .next(
                            WatchEndpoint {
                                video_id: Some(query.video_id.clone()),
                                playlist_id: None,
                                params: None,
                                index: None,
                            },
                            None,
                        )
                        .await
                        .ok()
                        .and_then(|n| n.lyrics_browse_id);
                }
                if let Some(bid) = browse_id {
                    innertube
                        .lyrics(&bid)
                        .await
                        .ok()
                        .flatten()
                        .filter(|s| !s.trim().is_empty())
                } else {
                    None
                }
            }
            LyricsProvider::NetEase => providers::netease_lyrics(http, query).await,
            LyricsProvider::QQMusic => providers::qqmusic_lyrics(http, query).await,
            LyricsProvider::Kugou => providers::kugou_lyrics(http, query).await,
            LyricsProvider::YouTubeCaptions => innertube
                .caption_lyrics(&query.video_id, false)
                .await
                .ok()
                .flatten(),
            // modules are asked by the app before the built-in sources, never from here
            LyricsProvider::Module => None,
        }?;

        if raw.trim().is_empty() {
            return None;
        }
        let lyrics = LyricsParser::parse(&raw, provider)?;
        if lyrics.lines.is_empty() {
            return None;
        }
        let sample_text: String = lyrics
            .lines
            .iter()
            .take(40)
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if !sample_text.chars().any(|c| c.is_alphabetic()) {
            return None;
        }
        let script = Script::dominant(&sample_text);
        Some(LyricsCandidate {
            id: provider.as_str().to_string(),
            provider,
            provider_name: provider.display_name().to_string(),
            lyrics,
            order,
            script,
        })
    }

    pub fn pick_best(
        candidates: &[LyricsCandidate],
        query: &LyricsQuery,
        provider_count: usize,
        order_first: bool,
    ) -> Option<LyricsCandidate> {
        if candidates.is_empty() {
            return None;
        }
        let meta_joined = format!(
            "{} {} {}",
            query.title,
            query.artist,
            query.album.as_deref().unwrap_or("")
        );
        let metadata = Script::dominant(&meta_joined);
        let mut reference: Option<Script> = if metadata.is_native() {
            Some(metadata)
        } else {
            candidates
                .iter()
                .find(|c| c.provider.is_language_reference() && c.script.is_native())
                .map(|c| c.script)
        };
        if reference == Some(Script::Han) && candidates.iter().any(|c| c.script == Script::Kana) {
            reference = Some(Script::Kana);
        }

        let regular: Vec<&LyricsCandidate> = candidates
            .iter()
            .filter(|c| !c.provider.is_chinese() && c.provider != LyricsProvider::YouTubeCaptions)
            .collect();
        let reg_langs: Vec<String> = regular.iter().map(|c| Self::language_key(c)).collect();
        let reg_scripts: Vec<Script> = regular.iter().map(|c| c.script).collect();
        let chinese_song = reference == Some(Script::Han)
            || (reference.is_none()
                && Self::majority(&reg_scripts, 1) == Some(Script::Han)
                && !candidates.iter().any(|c| c.script == Script::Kana));
        let hindi_song = reference == Some(Script::Devanagari)
            || candidates.iter().any(|c| c.script == Script::Devanagari || Self::latin_language(&c.lyrics) == Some("hi-Latn"));
        let song_lang = reference
            .map(|s| format!("{s:?}"))
            .or_else(|| Self::majority_str(&reg_langs, 1));

        // tiered eligibility matching Android's LyricsHelper.eligible
        let mut pool = regular;
        if chinese_song {
            pool.extend(candidates.iter().filter(|c| c.provider.is_chinese()));
        } else {
            pool.extend(candidates.iter().filter(|c| {
                c.provider.is_chinese()
                    && c.lyrics.sync == LyricsSync::Word
                    && c.script != Script::Han
                    && (song_lang.is_none() || Some(Self::language_key(c)) == song_lang)
            }));
        }
        if pool.is_empty() {
            pool = candidates
                .iter()
                .filter(|c| c.provider.is_chinese() && (chinese_song || c.script != Script::Han))
                .collect();
        }
        if pool.is_empty() {
            pool = candidates
                .iter()
                .filter(|c| c.provider == LyricsProvider::YouTubeCaptions)
                .collect();
        }
        if pool.is_empty() {
            return None;
        }

        // latin-aware language keys so an English translation of an Indonesian/Spanish song loses to majority vote
        let raw_keys: Vec<String> = pool.iter().map(|c| Self::language_key(c)).collect();
        let common_latin = raw_keys
            .iter()
            .filter(|k| k.starts_with("latin:"))
            .fold(HashMap::<&str, usize>::new(), |mut acc, k| {
                *acc.entry(k.as_str()).or_insert(0) += 1;
                acc
            })
            .into_iter()
            .max_by_key(|(_, cnt)| *cnt)
            .map(|(k, _)| k.to_string());
        let lang_keys: Vec<String> = raw_keys
            .into_iter()
            .map(|k| if k == "Latin" { common_latin.clone().unwrap_or(k) } else { k })
            .collect();

        let majority_lang = if reference.is_none() {
            Self::majority_str(&lang_keys, 2)
        } else {
            None
        };
        let pool_scripts: Vec<Script> = pool.iter().map(|c| c.script).collect();
        let mut trusted_native: HashSet<Script> = HashSet::new();
        if reference.is_none() && majority_lang.is_none() {
            let mut counts: HashMap<Script, usize> = HashMap::new();
            for &s in &pool_scripts {
                if s.is_native() {
                    *counts.entry(s).or_insert(0) += 1;
                }
            }
            for (s, cnt) in counts {
                if cnt >= 2 || s == Script::Kana || s == Script::Hangul {
                    trusted_native.insert(s);
                }
            }
        }

        let score = |idx: usize, candidate: &LyricsCandidate| -> i64 {
            let lat_lang = Self::latin_language(&candidate.lyrics);
            let hindi_match = hindi_song
                && (candidate.script == Script::Devanagari
                    || lat_lang == Some("hi-Latn")
                    || (candidate.script == Script::Latin && lat_lang.is_none()));
            let script_score: i64 = if hindi_match {
                3
            } else if let Some(ref_script) = reference {
                let same_family = (candidate.script == Script::Han && ref_script == Script::Kana)
                    || (candidate.script == Script::Kana && ref_script == Script::Han);
                if candidate.script == ref_script {
                    3
                } else if same_family {
                    2
                } else if candidate.script == Script::Unknown {
                    1
                } else {
                    0
                }
            } else if let Some(ref maj) = majority_lang {
                if &lang_keys[idx] == maj {
                    3
                } else if candidate.script == Script::Unknown {
                    1
                } else {
                    0
                }
            } else if !trusted_native.is_empty() {
                if trusted_native.contains(&candidate.script) {
                    2
                } else if candidate.script == Script::Unknown {
                    1
                } else {
                    0
                }
            } else if candidate.script.is_native() {
                0
            } else {
                1
            };

            // the phone's LyricsHelper.kt weights, script first, then timed beats plain, a hindi bonus, features (duet 4, unsplit word 3, backing 2), then provider order
            let timed_score: i64 = if candidate.lyrics.sync >= LyricsSync::Line { 1 } else { 0 };
            // with the override on, the user's order comes straight after the language and the timing
            if order_first {
                return script_score * 1_000_000 + timed_score * 100_000 + provider_count.saturating_sub(candidate.order) as i64;
            }
            let hindi_bonus: i64 = if hindi_match
                && matches!(candidate.provider, LyricsProvider::BetterLyrics | LyricsProvider::YouLyPlus)
            {
                10_000
            } else {
                0
            };
            let word_ok = candidate.lyrics.sync == LyricsSync::Word && !Self::is_syllable_split(&candidate.lyrics);
            let has_bg = candidate.lyrics.lines.iter().any(|l| l.backing.is_some());
            let features: i64 = (if candidate.lyrics.has_duet { 4 } else { 0 })
                + (if word_ok { 3 } else { 0 })
                + (if has_bg { 2 } else { 0 });
            let order_score: i64 = if chinese_song && candidate.provider.is_chinese() {
                (provider_count * 2).saturating_sub(candidate.order) as i64
            } else {
                provider_count.saturating_sub(candidate.order) as i64
            };
            script_score * 1_000_000 + timed_score * 100_000 + hindi_bonus + features * 1_000 + order_score
        };

        pool.into_iter()
            .enumerate()
            .max_by_key(|(idx, c)| score(*idx, c))
            .map(|(_, c)| c.clone())
    }

    // rejects word timings broken into syllables, like ba and by with no space, so they don't beat real word timing
    fn is_syllable_split(lyrics: &Lyrics) -> bool {
        let mut total_words = 0usize;
        let mut joined_short = 0usize;
        for line in lyrics.lines.iter().take(30) {
            for (i, w) in line.words.iter().enumerate() {
                let len = w.text.trim().chars().count();
                if len == 0 {
                    continue;
                }
                total_words += 1;
                if !w.space_after && i + 1 < line.words.len() && len <= 3 && w.text.chars().all(|c| c.is_ascii_alphabetic()) {
                    joined_short += 1;
                }
            }
        }
        total_words >= 12 && (joined_short as f32 / total_words as f32) >= 0.42
    }

    fn language_key(candidate: &LyricsCandidate) -> String {
        if candidate.script == Script::Latin {
            if let Some(lang) = Self::latin_language(&candidate.lyrics) {
                return format!("latin:{lang}");
            }
        }
        format!("{:?}", candidate.script)
    }

    // lightweight stop-word classifier matching Android's LyricsUtils.latinLanguage (en, id, es, fr, de, pt, it, hi-Latn)
    fn latin_language(lyrics: &Lyrics) -> Option<&'static str> {
        let sample: String = lyrics
            .lines
            .iter()
            .take(40)
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let words: Vec<&str> = sample
            .split(|c: char| !c.is_alphabetic() && c != '\'')
            .filter(|w| w.len() >= 2)
            .collect();
        if words.len() < 8 {
            return None;
        }
        const TABLES: &[(&str, &[&str])] = &[
            ("en", &["the", "and", "you", "that", "with", "for", "this", "have", "your", "when", "know", "just", "don't", "can't", "will", "from"]),
            ("id", &["yang", "dan", "aku", "kamu", "kau", "tidak", "tak", "ini", "itu", "untuk", "dengan", "kita", "dari", "bisa", "lagi", "cinta", "hati", "pernah"]),
            ("es", &["que", "los", "las", "por", "para", "con", "una", "como", "pero", "todo", "cuando", "amor", "quiero", "eres", "tengo", "siempre"]),
            ("fr", &["les", "des", "une", "que", "dans", "pour", "pas", "avec", "tout", "mais", "comme", "moi", "toi", "suis", "nous", "vous", "plus"]),
            ("de", &["und", "der", "die", "das", "ich", "nicht", "mit", "ein", "eine", "dich", "mich", "wir", "auch", "noch", "mein", "dein", "wenn"]),
            ("pt", &["que", "não", "nao", "com", "para", "uma", "por", "você", "voce", "tudo", "mais", "como", "meu", "minha", "quando", "amor"]),
            ("it", &["che", "non", "per", "una", "con", "come", "sono", "tutto", "quando", "amore", "sempre", "questo", "quello", "anche", "perché"]),
            ("hi-Latn", &["hai", "hain", "mein", "tum", "tera", "teri", "mera", "meri", "dil", "pyaar", "pyar", "nahi", "kya", "hum", "yeh", "woh", "raha", "hoon"]),
        ];
        let mut best: Option<(&'static str, usize)> = None;
        let mut runner_up = 0usize;
        for &(lang, stops) in TABLES {
            let hits = words.iter().filter(|w| stops.contains(w)).count();
            if hits > best.map_or(0, |b| b.1) {
                runner_up = best.map_or(0, |b| b.1);
                best = Some((lang, hits));
            } else if hits > runner_up {
                runner_up = hits;
            }
        }
        best.and_then(|(lang, hits)| if hits >= 4 && hits > runner_up + 1 { Some(lang) } else { None })
    }

    fn majority_str(keys: &[String], min_votes: usize) -> Option<String> {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for k in keys {
            if k != "Unknown" {
                *counts.entry(k.as_str()).or_insert(0) += 1;
            }
        }
        let mut ranked: Vec<(&str, usize)> = counts.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1));
        let &(top, top_val) = ranked.first()?;
        let runner_up = ranked.get(1).map(|r| r.1).unwrap_or(0);
        if top_val >= min_votes && top_val > runner_up {
            Some(top.to_string())
        } else {
            None
        }
    }

    fn majority(scripts: &[Script], min_votes: usize) -> Option<Script> {
        let mut counts: HashMap<Script, usize> = HashMap::new();
        for &s in scripts {
            if s != Script::Unknown {
                *counts.entry(s).or_insert(0) += 1;
            }
        }
        let mut ranked: Vec<(Script, usize)> = counts.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1));
        let &(top_script, top_val) = ranked.first()?;
        let runner_up = ranked.get(1).map(|r| r.1).unwrap_or(0);
        if top_val >= min_votes && top_val > runner_up {
            Some(top_script)
        } else {
            None
        }
    }
}
