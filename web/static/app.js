'use strict';
// Mochy Web: a single-page player over the /api and /stream routes of the Mochy server, dressed like the desktop app.
const $ = (s, r = document) => r.querySelector(s);
const el = (h) => { const t = document.createElement('template'); t.innerHTML = h.trim(); return t.content.firstChild; };
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const fmt = (s) => { s = Math.max(0, Math.floor(s || 0)); return Math.floor(s / 60) + ':' + String(s % 60).padStart(2, '0'); };

// covers always come through the server (/api/img), sized the way the desktop app asks youtube for them
function cover(u, px = 400) {
  if (!u) return '';
  if (settings.behavior.dataSaver) px = Math.min(px, 160);
  if (/googleusercontent\.com|ggpht\.com/.test(u)) { const c = u.lastIndexOf('='); if (c > 0) u = `${u.slice(0, c)}=w${px}-h${px}-l90-rj`; }
  else if (/i\.ytimg\.com\/vi\//.test(u)) u = u.slice(0, u.lastIndexOf('/')) + (px > 480 ? '/hq720.jpg' : px > 240 ? '/hqdefault.jpg' : '/mqdefault.jpg');
  return '/api/img?u=' + encodeURIComponent(u);
}
const bg = (u, px) => { const c = cover(u, px); return c ? `background-image:url('${c}')` : ''; };
// songs that come back without a picture get their video's still, like the desktop does
function fixCovers(o) {
  if (Array.isArray(o)) o.forEach(fixCovers);
  else if (o && typeof o === 'object') {
    if (typeof o.id === 'string' && 'thumbnail' in o && !o.thumbnail && 'artists' in o && 'title' in o && o.id.length === 11) o.thumbnail = `https://i.ytimg.com/vi/${o.id}/hq720.jpg`;
    for (const k in o) if (o[k] && typeof o[k] === 'object') fixCovers(o[k]);
  }
  return o;
}
function hideExplicitItems(value) {
  if (Array.isArray(value)) {
    return value
      .filter((item) => !(item && typeof item === 'object' && (
        (item.kind === 'song' && item.data?.explicit) ||
        (typeof item.id === 'string' && Array.isArray(item.artists) && item.explicit === true)
      )))
      .map(hideExplicitItems);
  }
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, hideExplicitItems(item)]));
  }
  return value;
}
const api = async (path) => {
  const r = await fetch('/api' + path);
  const j = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(j.error || r.statusText);
  return fixCovers(settings.behavior.hideExplicit ? hideExplicitItems(j) : j);
};
const store = {
  get(k, d) { try { return JSON.parse(localStorage.getItem('mochy.' + k)) ?? d; } catch { return d; } },
  set(k, v) { try { localStorage.setItem('mochy.' + k, JSON.stringify(v)); } catch {} },
};
const defaultSettings = {
  eq: { enabled: false, autoPreamp: true, preamp: 0, gains: [0, 0, 0, 0, 0, 0] },
  playback: { autoplay: true, rememberState: true, pauseOnMute: false, disableAutoSkip: false, skipTimeoutSecs: 12, audioQuality: 'auto' },
  nowPlaying: { lyricsSize: 1, romanizeLyrics: true, distanceBlur: true, highBloom: true },
  behavior: { dataSaver: false, hideExplicit: false },
  appearance: { coverRadius: 14, heroAutoTurn: true, animatedBackgrounds: true, blur: true, blurQuality: 'ultraLow', elementBlur: true, animations: true },
  profile: { name: '' },
  advanced: { providerOrder: ['BetterLyrics', 'Unison', 'YouLyPlus', 'LrcRed', 'SimpMusic', 'LrcLib', 'Deezer', 'YouTubeSubtitle', 'YouTubeMusic', 'NetEase', 'QQMusic', 'Kugou', 'YouTubeCaptions'], disabledProviders: [], sourceOrder: false },
};
const storedSettings = store.get('settings', {});
const settings = Object.fromEntries(Object.entries(defaultSettings).map(([group, defaults]) => [
  group,
  { ...defaults, ...(storedSettings[group] && typeof storedSettings[group] === 'object' ? storedSettings[group] : {}) },
]));
if (!Array.isArray(settings.eq.gains) || settings.eq.gains.length !== 6) settings.eq.gains = defaultSettings.eq.gains.slice();
if (!Array.isArray(settings.advanced.providerOrder)) settings.advanced.providerOrder = defaultSettings.advanced.providerOrder.slice();
if (!Array.isArray(settings.advanced.disabledProviders)) settings.advanced.disabledProviders = [];
const settingValue = (path) => path.split('.').reduce((value, key) => value?.[key], settings);
function setSetting(path, value) {
  const keys = path.split('.');
  let target = settings;
  for (const key of keys.slice(0, -1)) target = target[key];
  target[keys[keys.length - 1]] = value;
  store.set('settings', settings);
  applySettings();
}
function applySettings() {
  const appearance = settings.appearance;
  document.documentElement.style.setProperty('--cover-radius', `${Number(appearance.coverRadius) || 0}px`);
  document.documentElement.style.setProperty('--ambient-blur', appearance.blur ? (appearance.blurQuality === 'high' ? '90px' : appearance.blurQuality === 'low' ? '64px' : '42px') : '0px');
  document.documentElement.style.setProperty('--lyric-size', String(Number(settings.nowPlaying.lyricsSize) || 1));
  document.body.classList.toggle('no-motion', !appearance.animations);
  document.body.classList.toggle('no-blur', !appearance.blur);
  document.body.classList.toggle('no-lyric-blur', !settings.nowPlaying.distanceBlur);
  document.body.classList.toggle('no-element-blur', !appearance.elementBlur);
  document.body.classList.toggle('lyric-bloom', !!settings.nowPlaying.highBloom);
}
applySettings();
let toastT;
function toast(m) { const t = $('#toast'); t.textContent = m; t.classList.add('show'); clearTimeout(toastT); toastT = setTimeout(() => t.classList.remove('show'), 2000); }
const artistNames = (s) => (s.artists || []).map((a) => a.name).join(', ');

// ---------- static icons ----------
$('#logo').innerHTML = ic('mochy');
$('#b-prev').innerHTML = ic('prev'); $('#b-next').innerHTML = ic('next'); $('#b-play').innerHTML = ic('play');
$('#b-shuffle').innerHTML = ic('shuffle'); $('#b-repeat').innerHTML = ic('repeat'); $('#b-queue').innerHTML = ic('queue'); $('#b-lyrics').innerHTML = ic('lyrics');
$('#pane-close').innerHTML = ic('close');

// ---------- library (kept in this browser) ----------
let liked = store.get('liked', []);
let playlists = store.get('playlists', []);
const isLiked = (id) => liked.some((s) => s.id === id);
function toggleLike(song) {
  if (isLiked(song.id)) liked = liked.filter((s) => s.id !== song.id); else liked.unshift(song);
  store.set('liked', liked);
  document.querySelectorAll(`[data-heart="${song.id}"]`).forEach((b) => { b.classList.toggle('on', isLiked(song.id)); b.innerHTML = ic(isLiked(song.id) ? 'heartFilled' : 'heart'); });
}
const pinnedFirst = () => [...playlists].sort((a, b) => !!b.pinned - !!a.pinned);
function savePlaylists() { store.set('playlists', playlists); renderRail(); }
let railOpen = store.get('rail', true);
function renderRail() {
  const tab = (location.hash || '#/home').split('/')[1] || 'home';
  const n = (name, href, on, label) => `<a class="rb ${on ? 'on' : ''}" href="${href}" title="${label}" aria-label="${label}">${ic(on ? name + 'Filled' : name)}</a>`;
  const settingsTab = `<a class="rb ${tab === 'settings' ? 'on' : ''}" href="#/settings/audiolab" title="Settings" aria-label="Settings">${ic('settings')}</a>`;
  $('#rail-nav').innerHTML = n('home', '#/home', tab === 'home', 'Home') + n('library', '#/library', tab === 'library', 'Library') + n('search', '#/search', tab === 'search', 'Search') + settingsTab;
  $('#rail-pl').innerHTML = `<a class="pl-dot liked" data-pl="liked" href="#/liked" title="Liked songs">${ic('heartFilled')}</a>` + pinnedFirst().map((p) => `<a class="pl-dot" data-pl="${esc(p.id)}" href="#/pl/${p.id}" title="${esc(p.name)}" style="${p.songs[0] ? bg(p.songs[0].thumbnail, 96) : ''}">${p.songs[0] ? '' : esc(p.name[0]?.toUpperCase() || '?')}</a>`).join('') + `<button class="rb" id="newpl" title="New playlist" aria-label="New playlist">${ic('plus')}</button>`;
  $('#newpl').onclick = newPlaylist;
  $('#rail-pl').querySelectorAll('[data-pl]').forEach((a) => { a.oncontextmenu = (e) => { e.preventDefault(); ownMenu(e, playlists.find((x) => x.id === a.dataset.pl) || null); }; });
  $('#rail').classList.toggle('shut', !railOpen); document.body.classList.toggle('norail', !railOpen);
  $('#toggle').innerHTML = ic(railOpen ? 'sidebar' : 'sidebarExpand');
}
function newPlaylist(song) { const name = prompt('Playlist name'); if (!name) return; playlists.push({ id: Date.now().toString(36), name, songs: Array.isArray(song) ? song : song && song.id ? [song] : [] }); savePlaylists(); toast('Playlist created'); }
$('#toggle').onclick = () => { railOpen = !railOpen; store.set('rail', railOpen); renderRail(); };

// ---------- player ----------
const audio = $('#audio');
const P = { queue: [], idx: -1, shuffle: store.get('shuffle', false), repeat: store.get('repeat', 'off'), radioBusy: false, failed: 0 };
const cur = () => P.queue[P.idx];
const localTracks = new Map();
let lastPlayerStateSave = 0;
let restoringPlayerState = false, pendingPosition = 0;
let loadedAudioTrackId = null;
function savePlayerState(force = false) {
  if (restoringPlayerState) return;
  if (!settings.playback.rememberState || !P.queue.length || !cur()) {
    localStorage.removeItem('mochy.playerState');
    return;
  }
  if (!force && Date.now() - lastPlayerStateSave < 5000) return;
  const queue = P.queue.filter((song) => !song.id.startsWith('local:'));
  const index = queue.findIndex((song) => song.id === cur().id);
  if (index < 0) {
    localStorage.removeItem('mochy.playerState');
    return;
  }
  store.set('playerState', {
    queue,
    index,
    position: loadedAudioTrackId === cur().id && Number.isFinite(audio.currentTime) ? audio.currentTime : 0,
  });
  lastPlayerStateSave = Date.now();
}
function restorePlayerState() {
  const saved = store.get('playerState', null);
  if (!settings.playback.rememberState || !saved || !Array.isArray(saved.queue) ||
      !Number.isInteger(saved.index) || saved.index < 0 || saved.index >= saved.queue.length ||
      !saved.queue.every((song) => song && typeof song.id === 'string' && !song.id.startsWith('local:'))) return;
  restoringPlayerState = true;
  P.queue = saved.queue;
  P.idx = saved.index;
  const position = Number(saved.position);
  pendingPosition = position > 0 && Number.isFinite(position) ? position : 0;
  renderPill();
  renderQueue();
  loadLyrics(cur());
  mediaSession(cur());
  restoringPlayerState = false;
}
let audioContext = null, audioSource = null, eqFilters = [], eqPreamp = null;
function ensureAudioGraph() {
  if (!window.AudioContext && !window.webkitAudioContext) return;
  if (!audioContext) {
    const Context = window.AudioContext || window.webkitAudioContext;
    audioContext = new Context();
    audioSource = audioContext.createMediaElementSource(audio);
    eqFilters = [60, 230, 910, 3600, 7500, 14000].map((frequency, index) => {
      const filter = audioContext.createBiquadFilter();
      filter.type = index === 0 ? 'lowshelf' : index === 5 ? 'highshelf' : 'peaking';
      filter.frequency.value = frequency;
      filter.Q.value = index === 0 || index === 5 ? 0.71 : 1.41;
      return filter;
    });
    eqPreamp = audioContext.createGain();
    let node = audioSource;
    for (const filter of eqFilters) { node.connect(filter); node = filter; }
    node.connect(eqPreamp);
    eqPreamp.connect(audioContext.destination);
  }
  if (audioContext.state === 'suspended') audioContext.resume().catch(() => {});
  applyAudioSettings();
}
function applyAudioSettings() {
  if (!audioContext || !eqFilters.length) return;
  const enabled = !!settings.eq.enabled;
  eqFilters.forEach((filter, index) => {
    filter.gain.setTargetAtTime(enabled ? Number(settings.eq.gains[index]) || 0 : 0, audioContext.currentTime, 0.03);
  });
  const boost = enabled && settings.eq.autoPreamp ? Math.max(0, ...settings.eq.gains.map(Number)) : 0;
  const preamp = enabled ? Number(settings.eq.preamp) || 0 : 0;
  eqPreamp.gain.setTargetAtTime(Math.pow(10, (preamp - boost) / 20), audioContext.currentTime, 0.03);
}
function playList(songs, start = 0) { pendingPosition = 0; P.queue = songs.slice(); P.idx = start; load(); }
function playOne(song, forceRadio = false) { playList([song], 0); if (forceRadio || settings.playback.autoplay) fillRadio(song); }
async function fillRadio(song) {
  if (song.id.startsWith('local:')) return;
  if (P.radioBusy) return; P.radioBusy = true;
  try {
    const r = await api('/next?videoId=' + encodeURIComponent(song.id));
    if ((cur() && cur().id === song.id) || P.queue.length <= P.idx + 1) {
      const have = new Set(P.queue.map((s) => s.id));
      P.queue.push(...r.items.filter((s) => !have.has(s.id)));
      renderQueue();
    }
  } catch {} finally { P.radioBusy = false; }
}
function load() {
  const s = cur(); if (!s) return;
  loadedAudioTrackId = null;
  audio.dataset.songId = s.id;
  audio.src = localTracks.get(s.id)?.url || '/stream/' + encodeURIComponent(s.id);
  audio.addEventListener('loadedmetadata', () => { if (cur()?.id === s.id) loadedAudioTrackId = s.id; }, { once: true });
  if (settings.eq.enabled) ensureAudioGraph();
  if (pendingPosition > 0 && !localTracks.has(s.id)) {
    const position = pendingPosition;
    pendingPosition = 0;
    audio.addEventListener('loadedmetadata', () => { audio.currentTime = Math.min(position, audio.duration || position); }, { once: true });
  }
  audio.play().catch(() => {});
  renderPill(); renderQueue(); highlightRows(); loadLyrics(s); mediaSession(s);
  savePlayerState(true);
  const recent = store.get('recent', []).filter((x) => x.id !== s.id); recent.unshift(s); store.set('recent', recent.slice(0, 30));
}
function next(auto) {
  if (!P.queue.length) return;
  if (auto && P.repeat === 'one') { audio.currentTime = 0; audio.play(); return; }
  let n = P.idx + 1;
  if (P.shuffle && P.queue.length > 1) { do { n = Math.floor(Math.random() * P.queue.length); } while (n === P.idx); }
  if (n >= P.queue.length) { if (P.repeat === 'all') n = 0; else { if (settings.playback.autoplay) fillRadio(cur()); audio.pause(); return; } }
  P.idx = n; load();
  if (settings.playback.autoplay && P.queue.length - P.idx < 3) fillRadio(cur());
}
function prev() { if (audio.currentTime > 4 || P.idx <= 0) { audio.currentTime = 0; return; } P.idx--; load(); }
audio.addEventListener('ended', () => next(true));
audio.addEventListener('playing', () => { P.failed = 0; $('#b-play').innerHTML = ic('pause'); });
audio.addEventListener('pause', () => { $('#b-play').innerHTML = ic('play'); });
audio.addEventListener('error', () => {
  const s = cur(); if (!s) return;
  if (P.failed++ < 1 && !localTracks.has(s.id)) { audio.src = '/stream/' + encodeURIComponent(s.id) + '?r=' + Date.now(); audio.play().catch(() => {}); }
  else {
    toast("Couldn't play “" + s.title + "”");
    P.failed = 0;
    if (settings.playback.disableAutoSkip || localTracks.has(s.id)) audio.pause();
    else next(true);
  }
});
audio.addEventListener('timeupdate', () => {
  const d = audio.duration || cur()?.duration || 0;
  if (!scrubbing && d) $('#prog-fill').style.width = Math.min(100, (audio.currentTime / d) * 100) + '%';
  tickLyrics();
  savePlayerState();
  if ('mediaSession' in navigator && d && isFinite(d)) { try { navigator.mediaSession.setPositionState({ duration: d, position: Math.min(audio.currentTime, d), playbackRate: 1 }); } catch {} }
});
let scrubbing = false;
(function seekBar() {
  const p = $('#prog'); const to = (e) => { const r = p.getBoundingClientRect(); const f = Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)); $('#prog-fill').style.width = f * 100 + '%'; return f; };
  p.addEventListener('pointerdown', (e) => { scrubbing = true; p.setPointerCapture(e.pointerId); to(e); });
  p.addEventListener('pointermove', (e) => { if (scrubbing) to(e); });
  p.addEventListener('pointerup', (e) => { if (!scrubbing) return; const f = to(e); scrubbing = false; const d = audio.duration || cur()?.duration || 0; if (d) audio.currentTime = f * d; });
})();
$('#b-play').onclick = () => {
  if (!cur()) return;
  if (!audio.src || audio.dataset.songId !== cur().id) load();
  else audio.paused ? audio.play() : audio.pause();
};
$('#b-next').onclick = () => next(false);
$('#b-prev').onclick = prev;
$('#b-shuffle').onclick = () => { P.shuffle = !P.shuffle; store.set('shuffle', P.shuffle); syncToggles(); };
$('#b-repeat').onclick = () => { P.repeat = { off: 'all', all: 'one', one: 'off' }[P.repeat]; store.set('repeat', P.repeat); syncToggles(); };
function syncToggles() {
  if (typeof syncFullState === 'function' && cur()) syncFullState();
  $('#b-shuffle').classList.toggle('on', P.shuffle);
  const r = $('#b-repeat'); r.classList.toggle('on', P.repeat !== 'off'); r.innerHTML = ic(P.repeat === 'one' ? 'repeatOne' : 'repeat');
  $('#b-queue').classList.toggle('on', paneTab === 'queue' && paneOpen); $('#b-lyrics').classList.toggle('on', paneTab === 'lyrics' && paneOpen);
}
function renderPill() {
  const s = cur();
  $('#chip').innerHTML = `<div class="cv" style="${s ? bg(s.thumbnail, 96) : ''}">${s ? '' : ic('music')}</div><div class="tx"><div class="t">${esc(s ? s.title : 'Nothing playing')}</div><div class="a">${esc(s ? artistNames(s) : 'Pick a song')}</div></div>`;
  $('#chip').onclick = () => s && openFull();
  if (s) {
    document.title = `${s.title} · ${artistNames(s)}`;
    const a = $('#ambient');
    a.style.backgroundImage = settings.appearance.animatedBackgrounds && s.thumbnail ? `url('${cover(s.thumbnail, 200)}')` : '';
    a.classList.toggle('on', !!settings.appearance.animatedBackgrounds && !!s.thumbnail);
    $('#pane-bg').style.backgroundImage = `url('${cover(s.thumbnail, 200)}')`;
    if (typeof renderFull === 'function') renderFull();
  }
}
function mediaSession(s) {
  if (!('mediaSession' in navigator)) return;
  const abs = new URL(cover(s.thumbnail, 512), location.href).href;
  navigator.mediaSession.metadata = new MediaMetadata({ title: s.title, artist: artistNames(s), album: s.album?.name || '', artwork: [{ src: abs, sizes: '512x512' }] });
  navigator.mediaSession.setActionHandler('play', () => audio.play());
  navigator.mediaSession.setActionHandler('pause', () => audio.pause());
  navigator.mediaSession.setActionHandler('nexttrack', () => next(false));
  navigator.mediaSession.setActionHandler('previoustrack', prev);
  navigator.mediaSession.setActionHandler('seekto', (e) => { audio.currentTime = e.seekTime; });
}
document.addEventListener('keydown', (e) => {
  if (/INPUT|TEXTAREA/.test(document.activeElement.tagName)) return;
  if (e.code === 'Space') { e.preventDefault(); $('#b-play').click(); }
  else if (e.code === 'ArrowRight' && e.shiftKey) next(false);
  else if (e.code === 'ArrowLeft' && e.shiftKey) prev();
  else if (e.key === 'Escape') { if (fullOn) closeFull(); else closePane(); closeMenu(); }
});

// ---------- side pane: up next + lyrics ----------
let paneOpen = false, paneTab = 'queue';
function openPane(tab, toggleIfSame) {
  if (paneOpen && paneTab === tab && toggleIfSame !== true) return closePane();
  paneOpen = true; paneTab = tab;
  $('#pane').classList.remove('shut'); document.body.classList.add('pane-open');
  $('#tab-queue').classList.toggle('on', tab === 'queue'); $('#tab-lyrics').classList.toggle('on', tab === 'lyrics');
  $('#pane-queue').classList.toggle('hidden', tab !== 'queue'); $('#pane-lyrics').classList.toggle('hidden', tab !== 'lyrics');
  renderQueue(); tickLyrics(true); syncToggles();
}
function closePane() { paneOpen = false; $('#pane').classList.add('shut'); document.body.classList.remove('pane-open'); syncToggles(); }
$('#b-queue').onclick = () => openPane('queue');
$('#b-lyrics').onclick = () => openPane('lyrics');
$('#tab-queue').onclick = () => openPane('queue', true); $('#tab-lyrics').onclick = () => openPane('lyrics', true);
$('#pane-close').onclick = closePane;
function renderQueue() {
  savePlayerState(true);
  if (paneOpen && paneTab === 'queue') fillQueue($('#pane-queue'));
  if (fullOn && fullTab === 'queue') fillQueue($('#full-queue'));
}
function fillQueue(l) {
  l.innerHTML = '';
  if (!P.queue.length) { l.innerHTML = '<div class="ly-msg" style="padding:14px">Nothing queued. Pick a song to start.</div>'; return; }
  P.queue.forEach((s, i) => {
    const r = el(`<div class="tr2 ${i === P.idx ? 'cur' : ''}"><div class="cv" style="${bg(s.thumbnail, 96)}"></div><div class="m"><div class="t">${esc(s.title)}</div><div class="s">${esc(artistNames(s))}</div></div><div class="acts"><button class="ib" aria-label="Remove">${ic('close')}</button></div></div>`);
    r.onclick = () => { P.idx = i; load(); };
    r.oncontextmenu = (e) => { e.preventDefault(); songMenu(e, s, { at: i }); };
    r.querySelector('button').onclick = (e) => { e.stopPropagation(); P.queue.splice(i, 1); if (i < P.idx) P.idx--; else if (i === P.idx) { if (P.queue.length) load(); else audio.pause(); } renderQueue(); };
    l.appendChild(r);
  });
  l.querySelector('.cur')?.scrollIntoView({ block: 'center' });
}

// ---------- lyrics ----------
let LY = { lines: [], synced: false, active: -1, token: 0, provider: '', msg: 'Looking for lyrics…' };
const lyBoxes = () => [$('#pane-lyrics'), $('#full-lyrics')];
function drawLyrics() {
  lyBoxes().forEach((box) => {
    box.innerHTML = '';
    if (!LY.lines.length) { box.innerHTML = `<div class="ly-msg">${esc(LY.msg)}</div>`; return; }
    LY.lines.forEach((ln, i) => {
      const words = ln.words?.length > 1 && LY.synced;
      const d = el(`<div class="ly" data-i="${i}">${words ? ln.words.map((w, j) => `<span class="w" data-j="${j}">${esc(w.text)}</span>${w.spaceAfter ? ' ' : ''}`).join('') : esc(ln.text)}${ln.subLine ? `<small>${esc(ln.subLine)}</small>` : ''}</div>`);
      d.onclick = () => { if (LY.synced) audio.currentTime = ln.time; };
      box.appendChild(d);
    });
    box.appendChild(el(`<div class="ly-msg" style="margin-top:30px">Lyrics from ${esc(LY.provider || 'online')}</div>`));
  });
  LY.active = -1; tickLyrics(true);
}
async function loadLyrics(s) {
  const tok = ++LY.token; LY = { lines: [], synced: false, active: -1, token: tok, provider: '', msg: 'Looking for lyrics…' }; drawLyrics();
  if (s.id.startsWith('local:')) {
    LY.msg = 'Lyrics are not looked up for local files.';
    drawLyrics();
    return;
  }
  try {
    const q = new URLSearchParams({ videoId: s.id, title: s.title, artist: artistNames(s), duration: s.duration || -1 });
    if (s.album?.name) q.set('album', s.album.name);
    if (settings.advanced.sourceOrder) {
      const providers = settings.advanced.providerOrder.filter((name) => !settings.advanced.disabledProviders.includes(name));
      q.set('providers', providers.length ? providers.join(',') : 'none');
    }
    const r = await api('/lyrics?' + q);
    if (tok !== LY.token) return;
    const ly = r.lyrics;
    if (!ly || !ly.lines?.length) { LY.msg = 'No lyrics found for this song.'; return drawLyrics(); }
    LY.lines = ly.lines; LY.synced = !!ly.isSynced; LY.provider = ly.providerName; drawLyrics();
  } catch { if (tok === LY.token) { LY.msg = 'Couldn’t load lyrics.'; drawLyrics(); } }
}
function tickLyrics(force) {
  if (!LY.synced || !LY.lines.length) return;
  const showPane = paneOpen && paneTab === 'lyrics', showFull = fullOn && fullTab === 'lyrics';
  if (!force && !showPane && !showFull) return;
  const t = audio.currentTime + 0.15; let a = -1;
  for (let i = 0; i < LY.lines.length; i++) { if (LY.lines[i].time <= t) a = i; else break; }
  const changed = a !== LY.active || force; LY.active = a;
  [[$('#pane-lyrics'), showPane], [$('#full-lyrics'), showFull]].forEach(([box, vis]) => {
    const kids = box.children; if (kids.length < LY.lines.length) return;
    if (changed) {
      for (let i = 0; i < LY.lines.length; i++) { kids[i].classList.toggle('on', i === a); kids[i].classList.toggle('past', i < a); }
      if (a >= 0 && vis) { const k = kids[a]; box.scrollTo({ top: k.offsetTop - box.clientHeight / 2 + k.clientHeight / 2, behavior: force ? 'auto' : 'smooth' }); }
    }
    if (a >= 0) { const ln = LY.lines[a]; if (ln.words?.length > 1) kids[a].querySelectorAll('.w').forEach((w, j) => w.classList.toggle('done', ln.words[j].start <= audio.currentTime)); }
  });
}

// ---------- full player ----------
let fullOn = false, fullTab = 'lyrics', idleT;
$('#f-close').innerHTML = ic('chevron'); $('#f-fs').innerHTML = ic('expand');
$('#f-prev').innerHTML = ic('prev'); $('#f-next').innerHTML = ic('next'); $('#f-shuffle').innerHTML = ic('shuffle'); $('#f-repeat').innerHTML = ic('repeat');
$('#f-tab-lyrics').innerHTML = ic('lyrics'); $('#f-tab-queue').innerHTML = ic('queue'); $('#f-mute').innerHTML = ic('volume');
function openFull() { if (!cur()) return; fullOn = true; $('#full').classList.add('on'); renderFull(); setFullTab(fullTab); wake(); }
function closeFull() { fullOn = false; $('#full').classList.remove('on'); clearTimeout(idleT); if (document.fullscreenElement) document.exitFullscreen().catch(() => {}); }
function setFullTab(t) {
  fullTab = t; $('#full-lyrics').classList.toggle('hidden', t !== 'lyrics'); $('#full-queue').classList.toggle('hidden', t !== 'queue');
  $('#f-tab-lyrics').classList.toggle('on', t === 'lyrics'); $('#f-tab-queue').classList.toggle('on', t === 'queue');
  renderQueue(); tickLyrics(true);
}
const tabBtn = (t) => () => { const f = $('#full'); if (matchMedia('(max-width:820px),(hover:none) and (pointer:coarse)').matches && fullTab === t && f.classList.contains('show-right')) return f.classList.remove('show-right'); setFullTab(t); f.classList.add('show-right'); };
$('#f-tab-lyrics').onclick = tabBtn('lyrics'); $('#f-tab-queue').onclick = tabBtn('queue');
$('#f-close').onclick = closeFull;
$('#f-fs').onclick = () => { if (document.fullscreenElement) document.exitFullscreen(); else $('#full').requestFullscreen?.().catch(() => {}); };
$('#f-play').onclick = () => $('#b-play').click(); $('#f-next').onclick = () => next(false); $('#f-prev').onclick = prev;
$('#f-shuffle').onclick = () => $('#b-shuffle').click(); $('#f-repeat').onclick = () => $('#b-repeat').click();
function renderFull() {
  const s = cur(); if (!s) return;
  $('#f-cover').style.backgroundImage = `url('${cover(s.thumbnail, 800)}')`; $('#f-bg').style.backgroundImage = `url('${cover(s.thumbnail, 200)}')`;
  $('#f-title').textContent = s.title;
  $('#f-artist').innerHTML = (s.artists || []).map((a) => (a.id ? `<a href="#/artist/${esc(a.id)}" data-close>${esc(a.name)}</a>` : esc(a.name))).join(', ') + (s.album?.name ? ` <span style="opacity:.6">· ${esc(s.album.name)}</span>` : '');
  $('#f-artist').querySelectorAll('[data-close]').forEach((a) => a.addEventListener('click', closeFull));
  syncFullState();
}
function syncFullState() {
  const p = $('#f-play'); p.innerHTML = ic(audio.paused ? 'play' : 'pause'); p.classList.toggle('pl', !audio.paused);
  $('#full').classList.toggle('paused', audio.paused);
  $('#f-shuffle').classList.toggle('on', P.shuffle); $('#f-repeat').classList.toggle('on', P.repeat !== 'off'); $('#f-repeat').innerHTML = ic(P.repeat === 'one' ? 'repeatOne' : 'repeat');
}
function fullTime() {
  const d = audio.duration && isFinite(audio.duration) ? audio.duration : cur()?.duration || 0;
  $('#f-cur').textContent = fmt(audio.currentTime); $('#f-left').textContent = '-' + fmt(Math.max(0, d - audio.currentTime));
  if (!fScrub && d) $('#f-fill').style.width = Math.min(100, (audio.currentTime / d) * 100) + '%';
}
let fScrub = false;
(function () {
  const b = $('#f-bar'); const to = (e) => { const r = b.getBoundingClientRect(); const f = Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)); $('#f-fill').style.width = f * 100 + '%'; return f; };
  b.addEventListener('pointerdown', (e) => { fScrub = true; b.setPointerCapture(e.pointerId); to(e); });
  b.addEventListener('pointermove', (e) => { if (fScrub) { const f = to(e); const d = audio.duration || cur()?.duration || 0; $('#f-cur').textContent = fmt(f * d); $('#f-left').textContent = '-' + fmt(d - f * d); } });
  b.addEventListener('pointerup', (e) => { if (!fScrub) return; const f = to(e); fScrub = false; const d = audio.duration || cur()?.duration || 0; if (d) audio.currentTime = f * d; });
})();
$('#f-vol').value = store.get('vol', 100); audio.volume = $('#f-vol').value / 100;
$('#f-vol').oninput = (e) => { audio.volume = e.target.value / 100; audio.muted = false; store.set('vol', +e.target.value); $('#f-mute').innerHTML = ic(audio.volume === 0 ? 'mute' : 'volume'); };
$('#f-mute').onclick = () => {
  audio.muted = !audio.muted;
  $('#f-mute').innerHTML = ic(audio.muted ? 'mute' : 'volume');
  if (audio.muted && settings.playback.pauseOnMute) audio.pause();
};
// the buttons tuck away a few seconds after the pointer stops, while a song plays
function wake() { const f = $('#full'); f.classList.remove('idle'); clearTimeout(idleT); if (fullOn && !audio.paused) idleT = setTimeout(() => fullOn && !audio.paused && f.classList.add('idle'), 3200); }
['pointermove', 'pointerdown', 'keydown', 'touchstart'].forEach((ev) => $('#full').addEventListener(ev, wake, { passive: true }));
audio.addEventListener('play', () => { syncFullState(); wake(); }); audio.addEventListener('pause', () => { syncFullState(); wake(); });
audio.addEventListener('timeupdate', fullTime); audio.addEventListener('loadedmetadata', fullTime);

// ---------- menus ----------
// the one sheet every right click opens, like the desktop app's: big cards up top, groups of rows under, sub views in the same panel
let menuBack = null;
function closeMenu() { document.querySelectorAll('.menu, .menu-scrim').forEach((m) => m.remove()); menuBack = null; }
document.addEventListener('click', closeMenu);
document.addEventListener('keydown', (e) => { if (e.key === 'Escape') (menuBack ? menuBack() : closeMenu()); });
const songMenu = (e, song, ctx = {}) => sheet(e, { k: 'song', d: song, ...ctx });
const itemMenu = (e, it) => sheet(e, { k: it.kind, d: it.data });
const ownMenu = (e, pl) => sheet(e, { k: 'own', pl });

const ytUrl = (t) => {
  const d = t.d;
  if (t.k === 'song') return localTracks.has(d.id) ? null : 'https://music.youtube.com/watch?v=' + d.id;
  if (t.k === 'album') return 'https://music.youtube.com/browse/' + d.browseId;
  if (t.k === 'playlist') return 'https://music.youtube.com/playlist?list=' + d.id.replace(/^VL/, '');
  if (t.k === 'artist') return 'https://music.youtube.com/channel/' + d.id;
  return null;
};

// every song a target stands for, an artist's being its shuffle or radio mix
async function targetSongs(t, mode) {
  const d = t.d;
  if (t.k === 'song') return [d];
  if (t.k === 'own') return (t.pl ? t.pl.songs : liked).slice();
  if (t.k === 'album') {
    const a = await api('/album/' + d.browseId);
    return a.songs.map((s) => ({ ...s, thumbnail: s.thumbnail || a.album.thumbnail, album: s.album || { name: a.album.title, id: a.album.browseId } }));
  }
  if (t.k === 'playlist') {
    const all = []; let token;
    for (let i = 0; i < 5; i++) { // shortcut: first 5 pages, upgrade if huge playlists need all of it
      const r = await api('/playlist/' + d.id + (token ? '?token=' + encodeURIComponent(token) : ''));
      all.push(...r.songs); token = r.continuation; if (!token) break;
    }
    return all;
  }
  const a = await api('/artist/' + d.id);
  const ep = mode === 'radio' ? a.radioEndpoint : a.shuffleEndpoint;
  if (ep) {
    const r = await api('/next?' + new URLSearchParams({ ...(ep.videoId && { videoId: ep.videoId }), ...(ep.playlistId && { playlistId: ep.playlistId }), ...(ep.params && { params: ep.params }) }));
    if (r.items.length) return r.items;
  }
  const first = a.sections.find((s) => s.items.some((i) => i.kind === 'song'));
  return first ? first.items.filter((i) => i.kind === 'song').map((i) => i.data) : [];
}

async function downloadSong(song) {
  toast('Downloading…');
  const r = await fetch(localTracks.get(song.id)?.url || '/stream/' + encodeURIComponent(song.id));
  if (!r.ok) throw new Error('Download failed');
  const b = await r.blob();
  const ext = /webm/.test(b.type) ? 'webm' : /mp4|m4a|aac/.test(b.type) ? 'm4a' : /mpeg/.test(b.type) ? 'mp3' : 'audio';
  const a = Object.assign(document.createElement('a'), { href: URL.createObjectURL(b), download: `${artistNames(song)} - ${song.title}.${ext}`.replace(/[\\/:*?"<>|]/g, '_') });
  a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 4000);
}

// the cards and groups each kind of target shows, in the desktop's order
function sheetLayout(t) {
  const I = (act, icon, label, extra) => ({ act, icon, label, ...extra });
  const play = [I('play', 'play', 'Play'), I('shuffle', 'shuffle', 'Shuffle')];
  const lists = [I('next', 'playlistPlay', 'Play next'), I('queue', 'queueMusic', 'Add to queue'), I('addpl', 'playlistAdd', 'Add to a playlist')];
  const share = ytUrl(t) ? [I('share', 'share', 'Share')] : [];
  const d = t.d;
  let cards, groups;
  if (t.k === 'song') {
    cards = [I('download', 'download', 'Download'), I('next', 'playlistPlay', 'Play next')];
    groups = [
      [I('addpl', 'playlistAdd', 'Add to a playlist'), ...share, ...(d.album?.id ? [I('album', 'album', 'View album')] : []), ...(d.artists?.[0]?.id ? [I('artist', 'artist', 'View artist')] : [])],
      [I('radio', 'radio', 'Start radio'), I('queue', 'queueMusic', 'Add to queue')],
      [...(t.pl ? [I('unlist', 'close', 'Remove from this playlist')] : []), ...(t.at != null && t.at !== P.idx ? [I('unqueue', 'close', 'Remove from queue')] : [])], // the playing song can't leave the queue from under itself
    ];
  } else if (t.k === 'album') {
    cards = play; groups = [lists, [...share, ...(d.artists?.[0]?.id ? [I('artist', 'artist', 'View artist')] : [])]];
  } else if (t.k === 'playlist') {
    cards = play; groups = [lists, [I('radio', 'radio', 'Start radio'), ...share]];
  } else if (t.k === 'own') {
    cards = play; groups = [lists];
    if (t.pl) groups.push([I('edit', 'list', 'Edit'), I('pin', 'pin', t.pl.pinned ? 'Unpin' : 'Pin'), I('delete', 'close', 'Delete', { danger: true })]);
  } else {
    cards = [I('shuffle', 'shuffle', 'Shuffle'), I('radio', 'radio', 'Start radio')]; groups = [share];
  }
  return { cards, groups: groups.filter((g) => g.length) };
}

const menuRow = (x) => `<button class="menu-item${x.danger ? ' danger' : ''}" role="menuitem" data-a="${x.act}">${ic(x.icon)}<span>${esc(x.label)}</span></button>`;
function sheetHtml(t, page) {
  const head = (label) => `<button class="menu-item menu-head" role="menuitem" data-a="back">${ic('arrowLeft')}<span>${esc(label)}</span></button>`;
  if (page === 'playlists') {
    return `<div class="menu-group">${head('Add to a playlist')}<button class="menu-item" role="menuitem" data-a="new">${ic('plus')}<span>New playlist</span></button>${playlists.map((p) => `<button class="menu-item" role="menuitem" data-pl="${esc(p.id)}">${ic('playlistAdd')}<span>${esc(p.name)}</span></button>`).join('')}</div>`;
  }
  if (page === 'delete') {
    return `<div class="menu-group">${head('Delete playlist')}<div class="menu-note">Delete “${esc(t.pl.name)}”? This can't be undone.</div>${menuRow({ act: 'confirmdel', icon: 'close', label: 'Delete', danger: true })}</div>`;
  }
  const { cards, groups } = sheetLayout(t);
  return `<div class="menu-primary">${cards.map(menuRow).join('')}</div>${groups.map((g) => `<div class="menu-group">${g.map(menuRow).join('')}</div>`).join('')}`;
}

async function sheetAct(t, a, plId) {
  const d = t.d, own = t.pl;
  const queueIt = async (end) => {
    const s = await targetSongs(t); if (!s.length) return toast('Nothing to add');
    if (!cur()) playList(s, 0); else { P.queue.splice(end ? P.queue.length : P.idx + 1, 0, ...s); toast(end ? 'Added to queue' : 'Playing next'); renderQueue(); }
  };
  if (plId) {
    const p = playlists.find((x) => x.id === plId); if (!p) return;
    const add = (await targetSongs(t)).filter((s) => !p.songs.some((x) => x.id === s.id));
    p.songs.push(...add); savePlaylists(); toast('Added to ' + p.name);
    if (location.hash === '#/pl/' + p.id) route();
    return;
  }
  switch (a) {
    case 'play': return playList(await targetSongs(t), 0);
    case 'shuffle': return playList(shuffled(await targetSongs(t, 'shuffle')), 0);
    case 'next': return queueIt(false);
    case 'queue': return queueIt(true);
    case 'radio': {
      if (t.k === 'artist') return playList(await targetSongs(t, 'radio'), 0);
      const s = (await targetSongs(t))[0]; return s ? playOne(s, true) : toast('Nothing to play');
    }
    case 'album': location.hash = '#/album/' + d.album.id; return;
    case 'artist': location.hash = '#/artist/' + d.artists[0].id; return;
    case 'share': {
      const u = ytUrl(t);
      try { await navigator.clipboard.writeText(u); toast('Link copied'); } catch { prompt('Copy this link', u); }
      return;
    }
    case 'download': return downloadSong(d);
    case 'new': return newPlaylist(await targetSongs(t));
    case 'unlist': own && (own.songs = own.songs.filter((s) => s.id !== d.id)); savePlaylists(); toast('Removed'); if (/^#\/pl\//.test(location.hash)) route(); return;
    case 'unqueue': {
      if (P.queue[t.at]?.id !== d.id) return; // the queue moved on since the menu opened
      P.queue.splice(t.at, 1); if (t.at < P.idx) P.idx--; renderQueue(); toast('Removed from queue'); return;
    }
    case 'edit': {
      const n = prompt('Rename playlist', own.name); if (!n) return;
      own.name = n.trim() || own.name; savePlaylists(); if (/^#\/(pl|library)/.test(location.hash)) route(); return;
    }
    case 'pin': own.pinned = !own.pinned; savePlaylists(); toast(own.pinned ? 'Pinned' : 'Unpinned'); return;
    case 'confirmdel': {
      playlists = playlists.filter((x) => x !== own); savePlaylists();
      if (location.hash === '#/pl/' + own.id) location.hash = '#/library'; else if (location.hash === '#/library') route();
      return;
    }
  }
}

function sheet(e, t) {
  e.stopPropagation(); closeMenu();
  const anchor = e.currentTarget?.getBoundingClientRect?.();
  const at = e.type === 'contextmenu' || !anchor ? { x: e.clientX, y: e.clientY } : null;
  const scrim = el('<div class="menu-scrim"></div>');
  const m = el(`<div class="menu" role="menu" aria-label="Actions"></div>`);
  const place = () => {
    const b = m.getBoundingClientRect();
    let left = at ? at.x : anchor.left < innerWidth / 2 ? anchor.left : anchor.right - b.width;
    let top = at ? at.y + 8 : anchor.bottom + 8;
    if (top + b.height > innerHeight - 16) top = at ? at.y - b.height - 8 : anchor.top - b.height - 8;
    m.style.left = Math.max(16, Math.min(left, innerWidth - b.width - 16)) + 'px';
    m.style.top = Math.max(16, Math.min(top, innerHeight - b.height - 16)) + 'px';
  };
  const go = (page) => { m.innerHTML = sheetHtml(t, page); menuBack = page === 'actions' ? null : () => go('actions'); place(); };
  m.onclick = async (ev) => {
    ev.stopPropagation(); // sub views stay open, so only actions close it
    const b = ev.target.closest('button'); if (!b) return;
    const a = b.dataset.a;
    if (a === 'addpl') return go('playlists');
    if (a === 'delete') return go('delete');
    if (a === 'back') return go('actions');
    closeMenu();
    try { await sheetAct(t, a, b.dataset.pl); } catch (x) { toast(x.message); }
  };
  document.body.appendChild(scrim);
  document.body.appendChild(m);
  go('actions');
}

// ---------- rendering helpers ----------
function songRow(song, list, i, o = {}) {
  const r = el(`<div class="tr2" data-id="${esc(song.id)}">${o.rank ? `<div class="rank">${i + 1}</div>` : ''}${o.num ? `<div class="n">${i + 1}</div>` : ''}<div class="cv" style="${bg(song.thumbnail, 128)}"></div><div class="m"><div class="t">${esc(song.title)}${song.explicit ? ' <span class="muted" title="Explicit">🅴</span>' : ''}</div><div class="s">${esc(artistNames(song))}${song.album && o.album ? ' · ' + esc(song.album.name) : ''}</div></div><div class="acts"><button class="ib heart ${isLiked(song.id) ? 'on' : ''}" data-heart="${esc(song.id)}" aria-label="Like">${ic(isLiked(song.id) ? 'heartFilled' : 'heart')}</button><button class="ib" data-more aria-label="More options" title="More options">${ic('more')}</button></div>${o.dur && song.duration ? `<div class="d">${fmt(song.duration)}</div>` : ''}</div>`);
  r.onclick = () => (o.single ? playOne(song) : playList(list, i));
  r.querySelector('.heart').onclick = (e) => { e.stopPropagation(); toggleLike(song); };
  r.querySelector('[data-more]').onclick = (e) => songMenu(e, song, { pl: o.pl });
  r.oncontextmenu = (e) => { e.preventDefault(); songMenu(e, song, { pl: o.pl }); };
  return r;
}
function highlightRows() { document.querySelectorAll('.tr2[data-id]').forEach((r) => r.classList.toggle('cur', r.dataset.id === cur()?.id)); }
function itemSub(it) {
  const d = it.data;
  if (it.kind === 'song') return artistNames(d);
  if (it.kind === 'album') return 'Album · ' + (d.artists || []).map((a) => a.name).join(', ') + (d.year ? ' · ' + d.year : '');
  if (it.kind === 'artist') return d.subtitle || 'Artist';
  return 'Playlist' + (d.author ? ' · ' + d.author : '');
}
function itemHref(it) { const d = it.data; return it.kind === 'album' ? '#/album/' + d.browseId : it.kind === 'artist' ? '#/artist/' + d.id : it.kind === 'playlist' ? '#/playlist/' + d.id : null; }
function itemCard(it) {
  const d = it.data, kind = it.kind;
  const c = el(`<div class="card ${kind}"><div class="cov" style="${bg(d.thumbnail, 400)}">${kind === 'song' || kind === 'album' ? `<div class="pb">${ic('play')}</div>` : ''}</div><div class="w"><div class="t">${esc(d.title)}</div><div class="s">${esc(itemSub(it))}</div></div></div>`);
  c.onclick = (e) => {
    if (kind === 'song') return playOne(d);
    if (kind === 'album' && e.target.closest('.pb')) { e.stopPropagation(); api('/album/' + d.browseId).then((a) => playList(a.songs.map((s) => ({ ...s, thumbnail: s.thumbnail || a.album.thumbnail })), 0)).catch((x) => toast(x.message)); return; }
    location.hash = itemHref(it);
  };
  c.oncontextmenu = (e) => { e.preventDefault(); itemMenu(e, it); };
  return c;
}
function shelf(section) {
  const w = el(`<section><h2 class="sh">${esc(section.title)}</h2></section>`);
  const songs = section.items.filter((i) => i.kind === 'song').map((i) => i.data);
  if (songs.length >= 3 && songs.length === section.items.length) {
    const g = el('<div class="tgrid"></div>'); songs.forEach((s, i) => g.appendChild(songRow(s, songs, i))); w.appendChild(g);
  } else { const r = el('<div class="shelf"></div>'); section.items.forEach((it) => r.appendChild(itemCard(it))); w.appendChild(r); }
  return w;
}
// the home hero: a few big covers that turn by themselves
let heroTimer;
function hero(items) {
  clearInterval(heroTimer);
  const pick = items.slice(0, 6); if (!pick.length) return null;
  const h = el('<div class="hero"></div>');
  pick.forEach((it, i) => {
    const d = it.data; const href = itemHref(it);
    const s = el(`<div class="slide ${i ? '' : 'on'}"><div class="bg" style="${bg(d.thumbnail, 300)}"></div><div class="shade"></div><div class="art" style="${bg(d.thumbnail, 600)}"></div><div class="txt"><div class="kick">${esc(it.kind === 'song' ? 'Song' : it.kind)}</div><h2>${esc(d.title)}</h2><p>${esc(itemSub(it).replace(/^(Album|Playlist) · /, ''))}</p><span class="btn">${ic('play')} ${it.kind === 'song' ? 'Play' : 'Open'}</span></div></div>`);
    s.onclick = () => (it.kind === 'song' ? playOne(d) : (location.hash = href));
    s.oncontextmenu = (e) => { e.preventDefault(); itemMenu(e, it); };
    h.appendChild(s);
  });
  const dots = el('<div class="dots"></div>'); let n = 0;
  const go = (k) => { n = k; h.querySelectorAll('.slide').forEach((x, i) => x.classList.toggle('on', i === k)); dots.querySelectorAll('i').forEach((x, i) => x.classList.toggle('on', i === k)); };
  pick.forEach((_, i) => { const d = el(`<i class="${i ? '' : 'on'}"></i>`); d.onclick = (e) => { e.stopPropagation(); go(i); }; dots.appendChild(d); });
  h.appendChild(dots);
  if (settings.appearance.heroAutoTurn && settings.appearance.animations) {
    heroTimer = setInterval(() => { if (!document.body.contains(h)) return clearInterval(heroTimer); go((n + 1) % pick.length); }, 6500);
  }
  return h;
}
const spinner = () => '<div class="spin"></div>';
const view = $('#view');
const fail = (e) => (view.innerHTML = `<div class="err">Something went wrong: ${esc(e.message)}</div>`);
const shuffled = (a) => { a = a.slice(); for (let i = a.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [a[i], a[j]] = [a[j], a[i]]; } return a; };

// ---------- settings ----------
const settingsCategories = [
  ['audiolab', 'Audio Lab'], ['playback', 'Playback'], ['nowplaying', 'Now playing'],
  ['behavior', 'App behaviour'], ['appearance', 'Customisation'], ['storage', 'Storage'],
  ['devices', 'Device integration'], ['integrations', 'Integrations'], ['modules', 'Modules'],
  ['profiles', 'Profiles'], ['local', 'Local music'], ['advanced', 'Advanced'], ['experimental', 'Experimental'],
];
const providerDetails = {
  BetterLyrics: 'Word-by-word lyrics and backing vocals',
  Unison: 'Community lyrics matched to the video',
  YouLyPlus: 'Word-by-word lyrics from LyricsPlus',
  LrcRed: 'Timed lyrics from lrc.red',
  SimpMusic: 'Lyrics matched to the YouTube video',
  LrcLib: 'Community synced lyrics',
  Deezer: 'Deezer synced lyrics',
  YouTubeSubtitle: 'Uploaded YouTube subtitles',
  YouTubeMusic: 'YouTube Music lyrics',
  NetEase: 'Chinese-language lyrics',
  QQMusic: 'Chinese-language lyrics',
  Kugou: 'Chinese-language lyrics',
  YouTubeCaptions: 'Automatic captions, used as a fallback',
};
function settingControl(path, title, description, type, options = {}) {
  const value = settingValue(path);
  const detail = description ? `<small>${esc(description)}</small>` : '';
  if (type === 'toggle') {
    return `<label class="setting-row"><span><strong>${esc(title)}</strong>${detail}</span><input type="checkbox" data-pref="${esc(path)}" ${value ? 'checked' : ''}><i class="switch"></i></label>`;
  }
  if (type === 'disabled-toggle') {
    return `<label class="setting-row unavailable"><span><strong>${esc(title)}</strong>${detail}</span><input type="checkbox" ${value ? 'checked' : ''} disabled><i class="switch"></i></label>`;
  }
  if (type === 'range') {
    const min = options.min ?? 0, max = options.max ?? 100, step = options.step ?? 1;
    const suffix = options.suffix || '';
    const binding = options.disabled ? 'disabled' : `data-pref="${esc(path)}" data-suffix="${esc(suffix)}"`;
    return `<label class="setting-row setting-range ${options.disabled ? 'unavailable' : ''}"><span><strong>${esc(title)}</strong>${detail}</span><span class="range-control"><output>${esc(value)}${esc(suffix)}</output><input type="range" min="${min}" max="${max}" step="${step}" value="${Number(value) || 0}" ${binding}></span></label>`;
  }
  if (type === 'select') {
    const binding = options.disabled ? 'disabled' : `data-pref="${esc(path)}"`;
    return `<label class="setting-row ${options.disabled ? 'unavailable' : ''}"><span><strong>${esc(title)}</strong>${detail}</span><select ${binding}>${options.values.map(([v, label]) => `<option value="${esc(v)}" ${String(value) === String(v) ? 'selected' : ''}>${esc(label)}</option>`).join('')}</select></label>`;
  }
  return `<label class="setting-row"><span><strong>${esc(title)}</strong>${detail}</span><input class="setting-text" type="text" maxlength="${options.maxLength || 80}" value="${esc(value || '')}" data-pref="${esc(path)}"></label>`;
}
function settingsNote(title, copy, className = '') {
  return `<div class="settings-note ${className}"><strong>${esc(title)}</strong><p>${esc(copy)}</p></div>`;
}
function providerList() {
  return `<div class="setting-card"><div class="setting-card-title">Lyrics source order</div><p class="setting-help">Sources are checked in this order. Turn off any source you do not want Mochy to query.</p>${settings.advanced.providerOrder.map((name, index) => {
    const enabled = !settings.advanced.disabledProviders.includes(name);
    return `<div class="provider-row"><span class="provider-index">${index + 1}</span><span class="provider-name"><strong>${esc(name)}</strong><small>${esc(providerDetails[name] || '')}</small></span><button class="provider-move" data-provider-move="${index},-1" aria-label="Move ${esc(name)} up" ${index === 0 ? 'disabled' : ''}>↑</button><button class="provider-move" data-provider-move="${index},1" aria-label="Move ${esc(name)} down" ${index === settings.advanced.providerOrder.length - 1 ? 'disabled' : ''}>↓</button><input type="checkbox" aria-label="Enable ${esc(name)}" data-provider-enabled="${esc(name)}" ${enabled ? 'checked' : ''}></div>`;
  }).join('')}</div>`;
}
function settingsContent(category) {
  switch (category) {
    case 'audiolab':
      return `<h2>Audio Lab</h2><p class="settings-intro">Shape audio in this browser using its built-in equalizer.</p><div class="setting-card">
        ${settingControl('eq.enabled', 'Enable equalizer', 'Applies six filters to browser playback.', 'toggle')}
        ${settingControl('eq.autoPreamp', 'Auto-preamp', 'Automatically reduces gain to help prevent clipping.', 'toggle')}
        ${[60, 230, 910, 3600, 7500, 14000].map((freq, i) => settingControl(`eq.gains.${i}`, `${freq >= 1000 ? (freq / 1000) + ' kHz' : freq + ' Hz'}`, 'Filter gain', 'range', { min: -12, max: 12, step: 0.5, suffix: ' dB' })).join('')}
        ${settingControl('eq.preamp', 'Preamp', 'Additional output gain before playback.', 'range', { min: -12, max: 12, step: 0.5, suffix: ' dB' })}
      </div>${settingsNote('Audio quality', 'The server currently chooses the stream format. Browser playback quality selection is not exposed yet.')}${settingControl('playback.audioQuality', 'Preferred audio quality', 'Unavailable until the stream endpoint supports a quality override.', 'select', { values: [['auto', 'Auto'], ['high', 'High'], ['low', 'Low']], disabled: true })}`;
    case 'playback':
      return `<h2>Playback</h2><div class="setting-card">
        ${settingControl('playback.autoplay', 'Autoplay', 'Continue with radio recommendations when the queue ends.', 'toggle')}
          ${settingControl('playback.rememberState', 'Save last state', 'Restore your queue and position when this browser opens Mochy again.', 'toggle')}
        ${settingControl('playback.pauseOnMute', 'Pause when muted', 'Pause playback when you mute the full-screen player.', 'toggle')}
        ${settingControl('playback.disableAutoSkip', "Don't skip on failure", 'Pause instead of moving on after a track cannot play.', 'toggle')}
        ${settingControl('playback.skipTimeoutSecs', 'Skip timeout', 'Stream recovery currently uses a fixed timeout.', 'range', { min: 5, max: 30, step: 1, suffix: ' s', disabled: true })}
      </div>${settingsNote('Transition', 'Crossfade and silence trimming require a native audio mixer. Browser playback stays gapless where the browser supports it.')}`;
    case 'nowplaying':
      return `<h2>Now playing</h2><div class="setting-card">
        ${settingControl('nowPlaying.lyricsSize', 'Lyrics text size', 'Changes the size of synchronized lyrics.', 'range', { min: 0.8, max: 1.35, step: 0.05, suffix: '×' })}
        ${settingControl('nowPlaying.distanceBlur', 'Distance blur', 'Soften inactive lyrics lines.', 'toggle')}
        ${settingControl('nowPlaying.highBloom', 'High quality bloom', 'Add a soft glow to the active lyric line.', 'toggle')}
        ${settingControl('nowPlaying.romanizeLyrics', 'Romanise lyrics', 'Romanisation requires the desktop transliteration engine and is not available in the browser yet.', 'disabled-toggle')}
      </div>${settingsNote('Artwork', 'Animated Apple Music canvases and YouTube video backgrounds are native desktop features and are not available in this browser build.')}`;
    case 'behavior':
      return `<h2>App behaviour</h2><div class="setting-card">
        ${settingControl('behavior.dataSaver', 'Data saver', 'Use smaller artwork thumbnails to reduce image traffic.', 'toggle')}
        ${settingControl('behavior.hideExplicit', 'Hide explicit songs', 'Filter explicit tracks from home, search, albums and playlists.', 'toggle')}
      </div>${settingsNote('Background restriction', 'Browsers control background playback and resource use; the desktop process-level setting has no browser equivalent.')}`;
    case 'appearance':
      return `<h2>Customisation</h2><div class="setting-card">
        ${settingControl('appearance.coverRadius', 'Cover rounding', 'Artwork corner radius.', 'range', { min: 0, max: 24, step: 2, suffix: ' px' })}
        ${settingControl('appearance.heroAutoTurn', 'Auto-advance Home hero', 'Automatically rotate featured items.', 'toggle')}
        ${settingControl('appearance.animatedBackgrounds', 'Animated ambient backdrop', 'Show the current cover as the page background.', 'toggle')}
        ${settingControl('appearance.blur', 'Blur', 'Enable the ambient and glass blur effects.', 'toggle')}
        ${settingControl('appearance.blurQuality', 'Blur quality', 'Choose the strength of the ambient artwork blur.', 'select', { values: [['ultraLow', 'Ultra low'], ['low', 'Low'], ['high', 'High']] })}
        ${settingControl('appearance.elementBlur', 'Soft blur on lyrics', 'Soften inactive lyric lines.', 'toggle')}
        ${settingControl('appearance.animations', 'Animations', 'Enable interface transitions and hero motion.', 'toggle')}
      </div>`;
    case 'storage':
      return `<h2>Storage</h2>${settingsNote('Browser storage', `Likes, playlists, recent plays and preferences stay in this browser. Current library: ${liked.length} liked songs, ${playlists.length} playlists.`, 'storage-note')}
        <div class="setting-actions"><button class="btn" data-action="export">Export browser backup (.json)</button><button class="btn g" data-action="import">Import browser backup (.json)</button><button class="btn g" data-action="clear-recent">Clear recently played</button><button class="btn danger" data-action="reset-settings">Reset settings</button></div><input id="backup-file" class="hidden" type="file" accept="application/json,.json">`;
    case 'devices':
      return `<h2>Device integration</h2>${settingsNote('Native-only feature', 'The desktop Mochy Link pairs nearby phones over local-network discovery and a signed protocol. A browser page cannot provide the required background discovery or native device permissions.')} ${settingsNote('Available here', 'This web player supports browser Media Session controls and lock-screen metadata when your browser and operating system provide them.')}`;
    case 'integrations':
      return `<h2>Integrations</h2>${settingsNote('Native-only integrations', 'Discord Rich Presence, Last.fm scrobbling and ListenBrainz sign-in are managed by desktop background services. They are not connected in Mochy Web, so this page will not collect or store integration tokens.')}`;
    case 'modules':
      return `<h2>Modules</h2>${settingsNote('Modules are unavailable in Mochy Web', 'Desktop modules can run remote search, stream, lyrics and metadata providers. Adding arbitrary remote modules to a hosted web server requires a separate server-side security and account model.')}`;
    case 'profiles':
      return `<h2>Profiles</h2><div class="setting-card">${settingControl('profile.name', 'Profile name', 'A display name for this browser profile.', 'text', { maxLength: 32 })}</div>${settingsNote('Single browser profile', 'Desktop profiles isolate libraries and protect them with passcodes. Mochy Web currently keeps one library per browser; use separate browser profiles for separate listeners.')}`;
    case 'local':
      return `<h2>Local music</h2><div class="setting-actions"><button class="btn" data-action="pick-local">${ic('music')} Choose audio files</button><input id="local-files" class="hidden" type="file" accept="audio/*,.flac,.m4a,.mp3,.ogg,.wav" multiple></div>${settingsNote('Local playback', 'Selected files play in this tab only and are not uploaded. The browser does not grant Mochy access to scan folders or keep a persistent local music index.')}`;
    case 'advanced':
      return `<h2>Advanced</h2><div class="setting-card">${settingControl('advanced.sourceOrder', 'Use my source order', 'Use the order below when selecting lyrics providers.', 'toggle')}</div>${settings.advanced.sourceOrder ? providerList() : settingsNote('Lyrics sources', 'Enable “Use my source order” to choose and reorder the providers used for lyrics.')}${settingsNote('Updates & diagnostics', 'Mochy checks GitHub for a new release when you open it and asks before installing one. Native diagnostics are not available in the browser.')}`;
    case 'experimental':
      return `<h2>Experimental</h2>${settingsNote('No web experiments available', 'Desktop onboarding and experimental native rendering options are not part of this browser build.')}`;
    default:
      return '<h2>Settings</h2>';
  }
}
function renderSettings(category = 'audiolab') {
  if (!settingsCategories.some(([id]) => id === category)) category = 'audiolab';
  view.innerHTML = `<section class="settings-page"><header class="settings-header"><div><div class="k">MOCHY WEB</div><h1>Settings</h1></div><a class="btn g" href="#/home">Done</a></header><div class="settings-layout"><aside class="settings-sidebar"><label class="settings-search">${ic('search')}<input id="settings-search" type="search" placeholder="Find a category"></label><nav>${settingsCategories.map(([id, label]) => `<a class="settings-category ${id === category ? 'on' : ''}" href="#/settings/${id}" data-category-label="${esc(label.toLowerCase())}">${ic(id === category ? 'settings' : 'chevron')}<span>${esc(label)}</span></a>`).join('')}</nav></aside><div class="settings-content">${settingsContent(category)}</div></div></section>`;
  const search = $('#settings-search');
  search.oninput = () => {
    const term = search.value.trim().toLowerCase();
    view.querySelectorAll('.settings-category').forEach((item) => { item.hidden = !!term && !item.dataset.categoryLabel.includes(term); });
  };
  view.querySelectorAll('[data-pref]').forEach((input) => {
    const eventName = input.type === 'range' ? 'input' : 'change';
    input.addEventListener(eventName, () => {
      const path = input.dataset.pref;
      const value = input.type === 'checkbox' ? input.checked : input.type === 'range' ? Number(input.value) : input.value;
      setSetting(path, value);
      if (path === 'playback.rememberState') savePlayerState(true);
      if (path === 'advanced.sourceOrder') renderSettings('advanced');
      if (input.type === 'range') input.closest('.setting-row').querySelector('output').textContent = `${input.value}${input.dataset.suffix || ''}`;
      if (path.startsWith('eq.')) {
        if (settings.eq.enabled) ensureAudioGraph();
        else applyAudioSettings();
      }
      if (path.startsWith('appearance.') || path.startsWith('behavior.')) renderPill();
    });
  });
  view.querySelectorAll('[data-provider-enabled]').forEach((input) => {
    input.onchange = () => {
      const name = input.dataset.providerEnabled;
      settings.advanced.disabledProviders = input.checked
        ? settings.advanced.disabledProviders.filter((item) => item !== name)
        : [...new Set([...settings.advanced.disabledProviders, name])];
      store.set('settings', settings);
    };
  });
  view.querySelectorAll('[data-provider-move]').forEach((button) => {
    button.onclick = () => {
      const [index, offset] = button.dataset.providerMove.split(',').map(Number);
      const next = index + offset;
      if (next < 0 || next >= settings.advanced.providerOrder.length) return;
      [settings.advanced.providerOrder[index], settings.advanced.providerOrder[next]] = [settings.advanced.providerOrder[next], settings.advanced.providerOrder[index]];
      store.set('settings', settings);
      renderSettings('advanced');
    };
  });
  view.querySelector('[data-action="export"]')?.addEventListener('click', exportBackup);
  view.querySelector('[data-action="import"]')?.addEventListener('click', () => $('#backup-file').click());
  view.querySelector('#backup-file')?.addEventListener('change', importBackup);
  view.querySelector('[data-action="clear-recent"]')?.addEventListener('click', () => {
    if (!confirm('Clear recently played songs from this browser?')) return;
    store.set('recent', []);
    toast('Recently played cleared');
    renderSettings('storage');
  });
  view.querySelector('[data-action="reset-settings"]')?.addEventListener('click', () => {
    if (!confirm('Reset Mochy Web settings to their defaults? Your likes and playlists will be kept.')) return;
    for (const [group, defaults] of Object.entries(defaultSettings)) settings[group] = JSON.parse(JSON.stringify(defaults));
    store.set('settings', settings);
    applySettings();
    toast('Settings reset');
    renderSettings('audiolab');
  });
  view.querySelector('[data-action="pick-local"]')?.addEventListener('click', () => $('#local-files').click());
  view.querySelector('#local-files')?.addEventListener('change', playLocalFiles);
}
function exportBackup() {
  const data = {};
  for (const key of ['settings', 'liked', 'playlists', 'recent', 'shuffle', 'repeat', 'vol', 'rail']) data[key] = store.get(key, null);
  const blob = new Blob([JSON.stringify({ version: 1, exportedAt: new Date().toISOString(), data }, null, 2)], { type: 'application/json' });
  const link = document.createElement('a');
  const url = URL.createObjectURL(blob);
  link.href = url;
  link.download = 'mochy-web-backup.json';
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
  toast('Backup exported');
}
async function importBackup(event) {
  const file = event.target.files?.[0];
  if (!file) return;
  try {
    const backup = JSON.parse(await file.text());
    if (backup?.version !== 1 || !backup.data || typeof backup.data !== 'object' ||
        !Array.isArray(backup.data.liked) || !Array.isArray(backup.data.playlists) ||
        ('recent' in backup.data && !Array.isArray(backup.data.recent)) ||
        !backup.data.settings || typeof backup.data.settings !== 'object') {
      throw new Error('This is not a valid Mochy Web backup.');
    }
    if (backup.data.playlists.some((playlist) => !playlist || typeof playlist.id !== 'string' || typeof playlist.name !== 'string' || !Array.isArray(playlist.songs))) {
      throw new Error('The backup contains an invalid playlist.');
    }
    for (const key of ['settings', 'liked', 'playlists', 'recent', 'shuffle', 'repeat', 'vol', 'rail']) {
      if (key in backup.data) localStorage.setItem('mochy.' + key, JSON.stringify(backup.data[key]));
    }
    toast('Backup imported. Reloading…');
    setTimeout(() => location.reload(), 500);
  } catch (error) {
    toast(error instanceof SyntaxError ? 'The backup file is not valid JSON.' : error.message || 'Could not import that backup.');
  } finally {
    event.target.value = '';
  }
}
function playLocalFiles(event) {
  const tracks = [...(event.target.files || [])].map((file) => {
    const id = `local:${crypto.randomUUID?.() || Date.now().toString(36) + Math.random().toString(36).slice(2)}`;
    const track = { id, title: file.name.replace(/\.[^.]+$/, ''), artists: [{ name: 'Local file' }], duration: null, thumbnail: '', explicit: false };
    localTracks.set(id, { file, url: URL.createObjectURL(file) });
    return track;
  });
  if (tracks.length) {
    playList(tracks);
    toast(`Playing ${tracks.length} local file${tracks.length === 1 ? '' : 's'}`);
  }
  event.target.value = '';
}

// ---------- pages ----------
const pages = {
  async home() {
    view.innerHTML = spinner();
    const recent = store.get('recent', []);
    const h = await api('/home');
    view.innerHTML = '';
    const nonSong = h.sections.flatMap((s) => s.items).filter((i) => i.kind !== 'song' && i.data.thumbnail);
    const hi = hero(nonSong.length >= 3 ? nonSong : h.sections.flatMap((s) => s.items).filter((i) => i.data.thumbnail));
    if (hi) view.appendChild(hi);
    if (h.chips?.length) {
      const c = el('<div class="chips" style="margin-top:18px"></div>');
      h.chips.forEach((ch) => { const b = el(`<button class="chip">${esc(ch.title)}</button>`); b.onclick = async () => { const was = b.classList.contains('on'); c.querySelectorAll('.chip').forEach((x) => x.classList.remove('on')); if (!was) b.classList.add('on'); sec.innerHTML = spinner(); try { const r = await api('/home' + (was ? '' : '?params=' + encodeURIComponent(ch.params || ''))); sec.innerHTML = ''; r.sections.forEach((s) => sec.appendChild(shelf(s))); } catch (e) { sec.innerHTML = `<div class="err">${esc(e.message)}</div>`; } }; c.appendChild(b); });
      view.appendChild(c);
    }
    if (recent.length) view.appendChild(shelf({ title: 'Listen again', items: recent.slice(0, 12).map((d) => ({ kind: 'song', data: d })) }));
    const sec = el('<div></div>'); view.appendChild(sec);
    h.sections.forEach((s) => sec.appendChild(shelf(s)));
    highlightRows();
    let token = h.continuation, busy = false;
    view.onscroll = async () => { if (!token || busy || view.scrollTop + view.clientHeight < view.scrollHeight - 500 || !location.hash.startsWith('#/home')) return; busy = true; try { const r = await api('/home?token=' + encodeURIComponent(token)); token = r.continuation; r.sections.forEach((s) => sec.appendChild(shelf(s))); highlightRows(); } catch { token = null; } busy = false; };
  },
  async search(q) {
    q = decodeURIComponent(q || '');
    view.innerHTML = `<h1>Search</h1><div class="sbox">${ic('search')}<input class="search" id="sq" placeholder="Songs, albums, artists, playlists…" value="${esc(q)}" autocomplete="off"></div><div id="sugg" class="sugg"></div><div id="schips"></div><div id="sres"></div>`;
    const inp = $('#sq'); if (!q) inp.focus();
    let st; inp.oninput = () => { clearTimeout(st); st = setTimeout(async () => { const v = inp.value.trim(); if (!v) return ($('#sugg').innerHTML = ''); try { const r = await api('/suggest?q=' + encodeURIComponent(v)); if (inp.value.trim() !== v) return; $('#sugg').innerHTML = r.queries.slice(0, 6).map((x) => `<a href="#/search/${encodeURIComponent(x)}">${esc(x)}</a>`).join(''); } catch {} }, 200); };
    inp.onkeydown = (e) => { if (e.key === 'Enter' && inp.value.trim()) location.hash = '#/search/' + encodeURIComponent(inp.value.trim()); };
    const res = $('#sres');
    if (!q) { try { const m = await api('/moods'); m.slice(0, 3).forEach((sec) => { res.appendChild(el(`<h2 class="sh">${esc(sec.title)}</h2>`)); const g = el('<div class="chips"></div>'); sec.items.forEach((i) => { const a = el(`<a class="chip">${esc(i.title)}</a>`); a.href = '#/search/' + encodeURIComponent(i.title); g.appendChild(a); }); res.appendChild(g); }); } catch {} return; }
    $('#sugg').innerHTML = '';
    let filter = 'all'; const chips = el('<div class="chips"></div>');
    ['all', 'songs', 'albums', 'artists', 'playlists', 'videos'].forEach((f) => { const b = el(`<button class="chip ${f === filter ? 'on' : ''}">${f[0].toUpperCase() + f.slice(1)}</button>`); b.onclick = () => { filter = f; chips.querySelectorAll('.chip').forEach((x) => x.classList.remove('on')); b.classList.add('on'); run(); }; chips.appendChild(b); });
    $('#schips').appendChild(chips);
    async function run() {
      res.innerHTML = spinner();
      try {
        if (filter === 'all') {
          const r = await api('/search/summary?q=' + encodeURIComponent(q)); res.innerHTML = '';
          if (r.didYouMean) res.appendChild(el(`<p class="muted">Did you mean <a href="#/search/${encodeURIComponent(r.didYouMean)}" style="color:var(--accent)">${esc(r.didYouMean)}</a>?</p>`));
          if (r.top) { res.appendChild(el('<h2 class="sh">Top result</h2>')); const g = el('<div class="shelf"></div>'); g.appendChild(itemCard(r.top)); res.appendChild(g); }
          r.sections.forEach((s) => res.appendChild(shelf(s)));
          if (!r.top && !r.sections.length) res.innerHTML = '<p class="muted">Nothing found.</p>';
        } else {
          const r = await api(`/search?q=${encodeURIComponent(q)}&filter=${filter}`); res.innerHTML = '';
          const songs = r.items.filter((i) => i.kind === 'song').map((i) => i.data);
          if (songs.length) { const rows = el('<div class="rows"></div>'); songs.forEach((s, i) => rows.appendChild(songRow(s, songs, i, { album: true, dur: true }))); res.appendChild(rows); }
          const others = r.items.filter((i) => i.kind !== 'song'); if (others.length) { const g = el('<div class="grid"></div>'); others.forEach((i) => g.appendChild(itemCard(i))); res.appendChild(g); }
          if (!r.items.length) res.innerHTML = '<p class="muted">Nothing found.</p>';
        }
        highlightRows();
      } catch (e) { res.innerHTML = `<div class="err">${esc(e.message)}</div>`; }
    }
    run();
  },
  async album(id) {
    view.innerHTML = spinner(); const a = await api('/album/' + id); const al = a.album;
    view.innerHTML = `<div class="hd"><div class="cov" style="${bg(al.thumbnail, 500)}"></div><div><div class="k">Album${al.year ? ' · ' + al.year : ''}</div><h1>${esc(al.title)}</h1><div class="sub">${(al.artists || []).map((x) => x.id ? `<a href="#/artist/${esc(x.id)}">${esc(x.name)}</a>` : esc(x.name)).join(', ')} · ${a.songs.length} songs</div><div class="acts"><button class="btn" id="pa">${ic('play')} Play</button><button class="btn g" id="ps">${ic('shuffle')} Shuffle</button><button class="btn g" id="mo" aria-label="More options">${ic('more')}</button></div></div></div><div class="rows" id="rows"></div>`;
    $('#mo').onclick = (e) => sheet(e, { k: 'album', d: al });
    a.songs.forEach((s) => { s.thumbnail = al.thumbnail || s.thumbnail; if (!s.album) s.album = { name: al.title, id: al.browseId }; });
    a.songs.forEach((s, i) => $('#rows').appendChild(songRow(s, a.songs, i, { num: true, dur: true })));
    $('#pa').onclick = () => playList(a.songs, 0); $('#ps').onclick = () => playList(shuffled(a.songs), 0);
    if (a.otherVersions?.length) view.appendChild(shelf({ title: 'Other versions', items: a.otherVersions }));
    highlightRows();
  },
  async artist(id) {
    view.innerHTML = spinner(); const a = await api('/artist/' + id); const ar = a.artist;
    const first = a.sections.find((s) => s.items.some((i) => i.kind === 'song'));
    const firstSongs = first ? first.items.filter((i) => i.kind === 'song').map((i) => i.data) : [];
    view.innerHTML = `${a.banner ? `<div class="banner" style="${bg(a.banner, 1200)}"></div><div class="banner-t">` : '<div>'}<h1>${esc(ar.title)}</h1><div class="sub">${esc([a.monthlyListeners, a.subscribers && a.subscribers + ' subscribers'].filter(Boolean).join(' · '))}</div><div class="hd"><div class="acts"><button class="btn" id="pa">${ic('shuffle')} Shuffle</button><button class="btn g" id="pr">${ic('radio')} Radio</button><button class="btn g" id="mo" aria-label="More options">${ic('more')}</button></div></div></div>`;
    $('#mo').onclick = (e) => sheet(e, { k: 'artist', d: { id, title: ar.title } });
    if (a.description) view.appendChild(el(`<p class="muted" style="max-width:720px;margin:0 0 8px">${esc(a.description.slice(0, 340))}${a.description.length > 340 ? '…' : ''}</p>`));
    const go = async (ep) => { const r = await api('/next?' + new URLSearchParams({ ...(ep?.videoId && { videoId: ep.videoId }), ...(ep?.playlistId && { playlistId: ep.playlistId }), ...(ep?.params && { params: ep.params }) })); if (r.items.length) playList(r.items, 0); else toast('Nothing to play'); };
    $('#pa').onclick = () => (a.shuffleEndpoint ? go(a.shuffleEndpoint).catch((e) => toast(e.message)) : firstSongs.length && playList(shuffled(firstSongs), 0));
    $('#pr').onclick = () => (a.radioEndpoint ? go(a.radioEndpoint).catch((e) => toast(e.message)) : firstSongs[0] && playOne(firstSongs[0]));
    a.sections.forEach((s) => view.appendChild(shelf(s)));
    highlightRows();
  },
  async playlist(id) {
    view.innerHTML = spinner(); const p = await api('/playlist/' + id); const pl = p.playlist; const all = p.songs.slice();
    view.innerHTML = `<div class="hd"><div class="cov" style="${bg(pl.thumbnail || all[0]?.thumbnail, 500)}"></div><div><div class="k">Playlist${pl.author ? ' · ' + esc(pl.author) : ''}</div><h1>${esc(pl.title)}</h1><div class="acts"><button class="btn" id="pa">${ic('play')} Play</button><button class="btn g" id="ps">${ic('shuffle')} Shuffle</button><button class="btn g" id="mo" aria-label="More options">${ic('more')}</button></div></div></div><div class="rows" id="rows"></div>`;
    $('#mo').onclick = (e) => sheet(e, { k: 'playlist', d: { id, title: pl.title } });
    const rows = $('#rows'); const add = (songs, base) => songs.forEach((s, i) => rows.appendChild(songRow(s, all, base + i, { num: true, dur: true, album: true })));
    add(all, 0); $('#pa').onclick = () => playList(all, 0); $('#ps').onclick = () => playList(shuffled(all), 0);
    let token = p.continuation, busy = false;
    view.onscroll = async () => { if (token && !busy && view.scrollTop + view.clientHeight > view.scrollHeight - 500 && location.hash.startsWith('#/playlist')) { busy = true; try { const r = await api(`/playlist/${id}?token=${encodeURIComponent(token)}`); const base = all.length; all.push(...r.songs); token = r.continuation; add(r.songs, base); highlightRows(); } catch { token = null; } busy = false; } };
    highlightRows();
  },
  library() {
    view.innerHTML = `<h1>Library</h1><div class="chips"><a class="chip" href="#/liked">${ic('heartFilled')} Liked songs · ${liked.length}</a>${pinnedFirst().map((p) => `<a class="chip" data-pl="${esc(p.id)}" href="#/pl/${p.id}">${esc(p.name)} · ${p.songs.length}</a>`).join('')}<button class="chip" id="np">${ic('plus')} New playlist</button></div>`;
    $('#np').onclick = () => { newPlaylist(); pages.library(); };
    view.querySelectorAll('.chip[data-pl]').forEach((a) => { a.oncontextmenu = (e) => { e.preventDefault(); ownMenu(e, playlists.find((x) => x.id === a.dataset.pl)); }; });
    const recent = store.get('recent', []); if (recent.length) view.appendChild(shelf({ title: 'Recently played', items: recent.map((d) => ({ kind: 'song', data: d })) }));
    highlightRows();
  },
  liked() { localList('Liked songs', liked, null); },
  pl(id) { const p = playlists.find((x) => x.id === id); if (!p) return (view.innerHTML = '<p class="muted">Playlist not found.</p>'); localList(p.name, p.songs, p); },
  settings(category) { renderSettings(category); },
};
function localList(title, songs, pl) {
  view.innerHTML = `<h1>${esc(title)}</h1><p class="sub">${songs.length} songs · saved in this browser</p><div class="acts" style="display:flex;gap:8px;margin:14px 0 18px"><button class="btn" id="pa">${ic('play')} Play</button><button class="btn g" id="ps">${ic('shuffle')} Shuffle</button>${pl ? '<button class="btn g" id="rn">Rename</button><button class="btn g" id="dl">Delete</button>' : ''}<button class="btn g" id="mo" aria-label="More options">${ic('more')}</button></div><div class="rows" id="rows"></div>`;
  songs.forEach((s, i) => { const r = songRow(s, songs, i, { num: true, dur: true, album: true, pl }); if (pl) { const x = el(`<button class="ib" aria-label="Remove from playlist">${ic('close')}</button>`); x.onclick = (e) => { e.stopPropagation(); pl.songs.splice(i, 1); savePlaylists(); localList(title, pl.songs, pl); }; r.querySelector('.acts').appendChild(x); } $('#rows').appendChild(r); });
  $('#mo').onclick = (e) => ownMenu(e, pl);
  $('#pa').onclick = () => songs.length && playList(songs, 0); $('#ps').onclick = () => songs.length && playList(shuffled(songs), 0);
  if (pl) { $('#rn').onclick = () => { const n = prompt('Rename playlist', pl.name); if (n) { pl.name = n; savePlaylists(); localList(n, pl.songs, pl); } }; $('#dl').onclick = () => { if (confirm('Delete “' + pl.name + '”?')) { playlists = playlists.filter((x) => x !== pl); savePlaylists(); location.hash = '#/library'; } }; }
  highlightRows();
}

// ---------- router ----------
let navToken = 0;
async function route() {
  const [, page = 'home', ...rest] = (location.hash || '#/home').split('/');
  view.onscroll = null; view.scrollTop = 0; clearInterval(heroTimer); renderRail();
  const fn = pages[page] || pages.home; const tok = ++navToken;
  try { await fn(rest.join('/')); } catch (e) { if (tok === navToken) fail(e); }
}
addEventListener('hashchange', route);
restorePlayerState(); syncToggles(); renderPill(); route();

// ---------- updates ----------
// asks the server whether GitHub has a newer release; "Later" only hides it until the next page load, so the next visitor is asked again
async function checkUpdate() {
  let u; try { u = await (await fetch('/api/update')).json(); } catch { return; }
  const v = u.latest; if (!v) return;
  const card = el(`<div class="upd-card" role="dialog" aria-modal="true"></div>`);
  const scrim = el(`<div class="upd-scrim"></div>`); scrim.appendChild(card); document.body.appendChild(scrim);
  const show = (title, copy, buttons = '') => { card.innerHTML = `<h2>${esc(title)}</h2><p>${esc(copy)}</p>${buttons}`; };
  show('Update available', `Mochy ${v.version} is out, you have ${u.current}.`, `${v.notes ? `<pre class="upd-notes">${esc(v.notes)}</pre>` : ''}<div class="upd-acts"><button class="btn g" id="upd-later">Later</button>${v.installable ? '<button class="btn" id="upd-go">Update now</button>' : `<a class="btn" href="${esc(v.page)}" target="_blank" rel="noopener">View release</a>`}</div>`);
  $('#upd-later').onclick = () => scrim.remove();
  const go = $('#upd-go'); if (!go) return;
  go.onclick = async () => {
    show('Updating…', 'Downloading the new version. Mochy will restart and this page will reload.');
    try {
      const r = await fetch('/api/update/apply', { method: 'POST', headers: { 'X-Requested-With': 'mochy' } });
      if (!r.ok) throw new Error((await r.json().catch(() => ({}))).error || r.statusText);
    } catch (e) { show('Update failed', e.message, '<div class="upd-acts"><button class="btn g" id="upd-later">Close</button></div>'); $('#upd-later').onclick = () => scrim.remove(); return; }
    // the old server closes and the new one starts, so wait until it answers again
    let down = false;
    for (let i = 0; i < 90; i++) {
      await new Promise((r) => setTimeout(r, 1000));
      try {
        const n = await (await fetch('/api/update', { cache: 'no-store' })).json();
        if (n.current !== u.current || down) {
          // the new files may sit behind the old ones in the browser cache, so fetch them fresh before reloading
          await Promise.all(['/', '/app.js', '/style.css', '/icons.js'].map((f) => fetch(f, { cache: 'reload' }).catch(() => {})));
          return location.reload();
        }
      } catch { down = true; }
    }
    show('Still updating', 'Mochy is taking longer than usual to restart. Reload this page in a moment.');
  };
}
checkUpdate();
if ('serviceWorker' in navigator) navigator.serviceWorker.register('/sw.js').catch(() => {});
