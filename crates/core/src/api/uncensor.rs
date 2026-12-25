//! Каталог замен F_ckCensor (`list_v2.json`): прямые ссылки на оригиналы,
//! метаданные «призрачных» треков, альбомов и исполнителей, а также вставки
//! в страницы исполнителей и поиск.
//!
//! Структура файла и правила обработки повторяют эталонный `assets/inject.js`
//! (`parseListV2` / `postProcessMeta` / `insertArtistTracks` / `mergeSearch`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::Method;
use serde_json::Value;

use super::types::{parse_album, parse_artist, parse_track, Album, Artist, Named, Track};

const LIST_URL: &str = "https://s3.spb.sprinthost.ru/s3-1030490/list_v2.json";
const FALLBACK_URL: &str = "https://raw.githubusercontent.com/fcensor-data/FkCensorData/refs/heads/main/list_v2.json";
const TTL: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Debug)]
pub struct Replacement {
    pub url: String,
    pub duration_ms: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct TrackPatch {
    pub title: Option<String>,
    pub version: Option<String>,
    pub artists: Option<Vec<Named>>,
    pub cover: Option<String>,
    pub album_id: Option<String>,
    pub duration_ms: Option<u64>,
    /// `None` — поле отсутствует (вставка без фиксированной позиции),
    /// `Some(None)` — `insertionIndex: null` (исключить из вставок),
    /// `Some(Some(n))` — вставить на позицию `n`.
    pub insertion_index: Option<Option<i64>>,
    pub lyrics_url: Option<String>,
}

impl TrackPatch {
    fn has_meta(&self) -> bool {
        self.title.is_some()
            || self.version.is_some()
            || self.artists.is_some()
            || self.cover.is_some()
            || self.album_id.is_some()
            || self.duration_ms.is_some()
            || self.insertion_index.is_some()
    }

    /// Есть данные для показа трека; одна только ссылка на текст (`lyrics_url`) к ним не относится.
    fn has_track_meta(&self) -> bool {
        self.title.is_some()
            || self.version.is_some()
            || self.artists.is_some()
            || self.cover.is_some()
            || self.album_id.is_some()
            || self.duration_ms.is_some()
    }
}

#[derive(Clone, Debug, Default)]
pub struct AlbumPatch {
    pub title: Option<String>,
    pub artists: Option<Vec<Named>>,
    pub cover: Option<String>,
    pub year: Option<u32>,
    pub release_date: Option<String>,
    pub genre: Option<String>,
    /// Томальная структура альбома: каждый том — список id треков.
    pub volumes: Vec<Vec<String>>,
    /// Плоский список id треков в порядке томов.
    pub track_ids: Vec<String>,
    /// Вычисленный `postProcessMeta` список артистов, если у альбома нет своих.
    pub track_artists: Option<Vec<Named>>,
    pub insertion_index: Option<Option<i64>>,
    pub replace_artists_in_album_volumes: bool,
}

impl AlbumPatch {
    fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.artists.is_none()
            && self.cover.is_none()
            && self.year.is_none()
            && self.release_date.is_none()
            && self.genre.is_none()
            && self.volumes.is_empty()
            && self.track_ids.is_empty()
            && self.insertion_index.is_none()
    }
}

#[derive(Clone, Debug, Default)]
pub struct ArtistMeta {
    pub popular: Vec<String>,
    pub name: Option<String>,
    pub cover: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Insertion {
    pub release_id: String,
    pub index: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct ArtistInsertions {
    pub tracks: Vec<Insertion>,
    pub albums: Vec<Insertion>,
}

impl ArtistInsertions {
    fn push_unique(&mut self, kind: &str, item: Insertion) {
        let list = if kind == "albums" { &mut self.albums } else { &mut self.tracks };
        if !list.iter().any(|x| x.release_id == item.release_id) {
            list.push(item);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub replacements: HashMap<String, Replacement>,
    pub tracks: HashMap<String, TrackPatch>,
    pub albums: HashMap<String, AlbumPatch>,
    pub artists: HashMap<String, ArtistMeta>,
    /// artist_id -> вставки треков и альбомов (явные + вычисленные).
    pub insertions: HashMap<String, ArtistInsertions>,
    /// track_id -> album_id (из томов альбомов).
    pub track_albums: HashMap<String, String>,
    /// artist_id -> имя из метаданных треков/альбомов (для «призрачных» исполнителей).
    pub artist_names: HashMap<String, String>,
    /// Все id треков из томов альбомов (в порядке обхода), для поискового индекса.
    pub volume_track_ids: Vec<String>,
}

/// Элемент поискового индекса: готовый объект для выдачи без дополнительных запросов.
#[derive(Clone, Debug)]
pub struct IndexItem {
    pub id: String,
    pub key: String,
    pub title: String,
    pub track: Option<Track>,
    pub album: Option<Album>,
    pub artist: Option<Artist>,
}

#[derive(Clone, Debug, Default)]
pub struct SearchIndex {
    pub tracks: Vec<IndexItem>,
    pub albums: Vec<IndexItem>,
    pub artists: Vec<IndexItem>,
}

#[derive(Default)]
struct Cache {
    at: Option<Instant>,
    catalog: Arc<Catalog>,
}

static INDEX: OnceLock<Mutex<Option<(Arc<Catalog>, Arc<SearchIndex>)>>> = OnceLock::new();

static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

fn cache() -> &'static Mutex<Cache> {
    CACHE.get_or_init(|| Mutex::new(Cache::default()))
}

fn with_v(url: &str, v: Option<&Value>) -> String {
    let Some(v) = v else { return url.to_string() };
    let s = match v {
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return url.to_string(),
    };
    let sep = if url.contains('?') { "&" } else { "?" };
    format!("{url}{sep}v={}", urlencoding(&s))
}

fn urlencoding(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        let c = b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

fn httpsify(url: &str) -> String {
    if url.contains("://") { url.to_string() } else { format!("https://{url}") }
}

fn normalize_cover(uri: &str) -> String {
    uri.trim().trim_start_matches("https://").trim_start_matches("http://").to_string()
}

fn as_id(v: &Value) -> Option<String> {
    match v {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Object(m) => m.get("id").and_then(as_id),
        _ => None,
    }
}

fn as_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn parse_named_list(v: Option<&Value>) -> Option<Vec<Named>> {
    let arr = v?.as_array()?;
    let mut out = Vec::new();
    for it in arr {
        let id = it.get("id").and_then(as_id).unwrap_or_default();
        let name = it.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if name.is_empty() && id.is_empty() { continue; }
        out.push(Named {
            id,
            name,
            cover: it.get("coverUri").and_then(|x| x.as_str()).map(|s| s.to_string()),
            cutout: it.get("cutoutCoverUri").and_then(|x| x.as_str()).map(|s| s.to_string()),
            various: false,
            decomposed: Vec::new(),
        });
    }
    if out.is_empty() { None } else { Some(out) }
}

fn insertion_index(v: &Value, fc: Option<&Value>) -> Option<Option<i64>> {
    let raw = fc.and_then(|x| x.get("insertionIndex")).or_else(|| v.get("insertionIndex"))?;
    if raw.is_null() { Some(None) } else { Some(as_i64(raw)) }
}

fn parse_track_patch(v: &Value) -> TrackPatch {
    let fc = v.get("__fckCensor");
    let get = |k: &str| v.get(k).or_else(|| fc.and_then(|x| x.get(k)));
    TrackPatch {
        title: get("title").and_then(|x| x.as_str()).map(|s| s.to_string()),
        version: get("version").and_then(|x| x.as_str()).map(|s| s.to_string()),
        artists: parse_named_list(get("artists")),
        cover: get("coverUri").or_else(|| get("ogImage")).and_then(|x| x.as_str()).map(normalize_cover),
        album_id: get("albumId").and_then(as_id),
        duration_ms: get("durationMs").and_then(|x| x.as_u64()),
        insertion_index: insertion_index(v, fc),
        lyrics_url: fc.and_then(|x| x.get("lyrics")).and_then(|x| x.as_str()).map(|s| httpsify(s)),
    }
}

fn parse_album_patch(v: &Value) -> AlbumPatch {
    let fc = v.get("__fckCensor");
    let get = |k: &str| v.get(k).or_else(|| fc.and_then(|x| x.get(k)));
    let mut volumes: Vec<Vec<String>> = Vec::new();
    let mut track_ids: Vec<String> = Vec::new();
    if let Some(vols) = get("volumes").and_then(|x| x.as_array()) {
        for vol in vols {
            if let Some(arr) = vol.as_array() {
                let mut ids = Vec::new();
                for item in arr {
                    if let Some(id) = as_id(item) {
                        if !track_ids.contains(&id) { track_ids.push(id.clone()); }
                        ids.push(id);
                    }
                }
                if !ids.is_empty() { volumes.push(ids); }
            }
        }
    }
    let year = get("year")
        .and_then(|x| x.as_u64())
        .or_else(|| get("releaseDate").and_then(|x| x.as_str()).and_then(|s| s.get(..4)).and_then(|s| s.parse().ok()))
        .map(|x| x as u32);
    AlbumPatch {
        title: get("title").and_then(|x| x.as_str()).map(|s| s.to_string()),
        artists: parse_named_list(get("artists")),
        cover: get("coverUri").or_else(|| get("ogImage")).and_then(|x| x.as_str()).map(normalize_cover),
        year,
        release_date: get("releaseDate").and_then(|x| x.as_str()).map(|s| s.to_string()),
        genre: get("genre").and_then(|x| x.as_str()).map(|s| s.to_string()),
        volumes,
        track_ids,
        track_artists: parse_named_list(fc.and_then(|x| x.get("trackArtists"))),
        insertion_index: insertion_index(v, fc),
        replace_artists_in_album_volumes: fc.and_then(|x| x.get("replaceArtistsInAlbumVolumes")).and_then(Value::as_bool).unwrap_or(false),
    }
}

fn parse_artist_patch(v: &Value) -> ArtistMeta {
    let fc = v.get("__fckCensor");
    ArtistMeta {
        popular: fc
            .and_then(|x| x.get("popular"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(as_id).collect())
            .unwrap_or_default(),
        name: v.get("name").and_then(|x| x.as_str()).map(String::from),
        cover: v.pointer("/cover/uri").or_else(|| v.get("ogImage")).and_then(|x| x.as_str()).map(normalize_cover),
    }
}

fn parse_catalog(body: &str) -> Catalog {
    let root: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return Catalog::default(),
    };
    let mut out = Catalog::default();
    let Some(sources) = root.get("sources").and_then(|v| v.as_array()) else { return out };
    let mut storages: Vec<&Value> = Vec::new();
    for source in sources {
        if let Some(arr) = source.get("tracksStorages").and_then(|v| v.as_array()) {
            for s in arr {
                storages.insert(0, s);
            }
        }
        if let Some(tracks) = source.get("tracks").and_then(|v| v.as_object()) {
            for (id, t) in tracks {
                if !out.tracks.contains_key(id) {
                    out.tracks.insert(id.clone(), parse_track_patch(t));
                }
            }
        }
        if let Some(albums) = source.get("albums").and_then(|v| v.as_object()) {
            for (id, a) in albums {
                if !out.albums.contains_key(id) {
                    out.albums.insert(id.clone(), parse_album_patch(a));
                }
            }
        }
        if let Some(artists) = source.get("artists").and_then(|v| v.as_object()) {
            for (id, a) in artists {
                if !out.artists.contains_key(id) {
                    out.artists.insert(id.clone(), parse_artist_patch(a));
                }
            }
        }
        if let Some(ins) = source.get("artistsInsertions").and_then(|v| v.as_object()) {
            for (artist_id, v) in ins {
                let entry = out.insertions.entry(artist_id.clone()).or_default();
                for key in ["albums", "tracks"] {
                    if let Some(arr) = v.get(key).and_then(|x| x.as_array()) {
                        for it in arr {
                            if let Some(rid) = it.get("releaseId").and_then(as_id).or_else(|| as_id(it)) {
                                let index = it.get("index").and_then(as_i64);
                                entry.push_unique(key, Insertion { release_id: rid, index });
                            }
                        }
                    }
                }
            }
        }
    }

    for storage in storages {
        let template = storage.get("urlTemplate").and_then(|v| v.as_str());
        if let Some(tracks) = storage.get("tracks").and_then(|v| v.as_object()) {
            for (track_id, value) in tracks {
                if out.replacements.contains_key(track_id) { continue; }
                let (raw, v, duration) = match value {
                    Value::String(s) => (Some(s.clone()), None, None),
                    Value::Number(n) => (Some(n.to_string()), None, None),
                    Value::Object(m) => (
                        m.get("url").and_then(|x| match x {
                            Value::String(s) => Some(s.clone()),
                            Value::Number(n) => Some(n.to_string()),
                            _ => None,
                        }).or_else(|| Some(track_id.clone())),
                        m.get("v"),
                        m.get("durationMs").and_then(Value::as_u64),
                    ),
                    _ => (None, None, None),
                };
                let Some(raw) = raw else { continue };
                let url = if raw.contains("://") { raw } else if let Some(tpl) = template { tpl.replace("%%", &raw) } else { continue };
                let url = with_v(&url, v);
                if !url.is_empty() {
                    out.replacements.insert(track_id.clone(), Replacement { url: httpsify(&url), duration_ms: duration });
                }
                if let Some(ms) = duration {
                    let p = out.tracks.entry(track_id.clone()).or_default();
                    if p.duration_ms.is_none() { p.duration_ms = Some(ms); }
                }
            }
        }
        if let Some(template) = template {
            if let Some(track_ids) = storage.get("trackIds").and_then(|v| v.as_array()) {
                for item in track_ids {
                    let Some(track_id) = as_id(item) else { continue };
                    let v = item.as_object().and_then(|m| m.get("v"));
                    let duration = item.as_object().and_then(|m| m.get("durationMs")).and_then(Value::as_u64);
                    if !out.replacements.contains_key(&track_id) {
                        let url = with_v(&template.replace("%%", &track_id), v);
                        out.replacements.insert(track_id.clone(), Replacement { url: httpsify(&url), duration_ms: duration });
                    }
                    if let Some(ms) = duration {
                        let p = out.tracks.entry(track_id.clone()).or_default();
                        if p.duration_ms.is_none() { p.duration_ms = Some(ms); }
                    }
                }
            }
        }
    }

    post_process_meta(&mut out);
    out
}

/// Эквивалент `postProcessMeta` из эталонного inject.js.
fn post_process_meta(c: &mut Catalog) {
    // 1. У альбомов без своих артистов выводим часто встречающегося артиста по трекам томов.
    let album_ids: Vec<String> = c.albums.keys().cloned().collect();
    for aid in &album_ids {
        let Some(album) = c.albums.get(aid) else { continue };
        if album.artists.as_ref().is_some_and(|a| !a.is_empty()) || album.volumes.is_empty() {
            continue;
        }
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut by_key: HashMap<String, Vec<Named>> = HashMap::new();
        for vol in &album.volumes {
            for tid in vol {
                let Some(artists) = c.tracks.get(tid).and_then(|t| t.artists.as_ref()) else { continue };
                if artists.is_empty() { continue; }
                let key = artists.iter().map(|a| a.id.as_str()).collect::<Vec<_>>().join(",");
                *counts.entry(key.clone()).or_default() += 1;
                by_key.entry(key).or_insert_with(|| artists.clone());
            }
        }
        if let Some(best) = counts.into_iter().max_by_key(|(_, n)| *n).map(|(k, _)| k) {
            if let Some(artists) = by_key.get(&best) {
                if let Some(album) = c.albums.get_mut(aid) {
                    album.track_artists = Some(artists.clone());
                }
            }
        }
    }

    // 2. Вставки по `insertionIndex` для всех треков/альбомов с артистами.
    for (id, p) in &c.tracks {
        let Some(artists) = p.artists.as_ref().filter(|a| !a.is_empty()) else { continue };
        if p.insertion_index == Some(None) { continue; }
        for a in artists {
            if a.id.is_empty() { continue; }
            c.artist_names.entry(a.id.clone()).or_insert_with(|| a.name.clone());
            c.insertions.entry(a.id.clone()).or_default().push_unique(
                "tracks",
                Insertion { release_id: id.clone(), index: p.insertion_index.flatten() },
            );
        }
    }
    for (id, p) in &c.albums {
        let artists = p.artists.as_ref().filter(|a| !a.is_empty()).or(p.track_artists.as_ref());
        let Some(artists) = artists else { continue };
        if p.insertion_index == Some(None) { continue; }
        for a in artists {
            if a.id.is_empty() { continue; }
            c.artist_names.entry(a.id.clone()).or_insert_with(|| a.name.clone());
            c.insertions.entry(a.id.clone()).or_default().push_unique(
                "albums",
                Insertion { release_id: id.clone(), index: p.insertion_index.flatten() },
            );
        }
    }

    // 3. `trackAlbums` + наследование обложки альбома трекам.
    let mut covers: Vec<(String, String)> = Vec::new();
    for (aid, album) in &c.albums {
        for vol in &album.volumes {
            for tid in vol {
                if !c.track_albums.contains_key(tid) {
                    c.track_albums.insert(tid.clone(), aid.clone());
                }
                if !c.volume_track_ids.contains(tid) {
                    c.volume_track_ids.push(tid.clone());
                }
                if let Some(cover) = &album.cover {
                    if let Some(p) = c.tracks.get_mut(tid) {
                        if p.cover.is_none() && p.has_meta() {
                            covers.push((tid.clone(), cover.clone()));
                        }
                    }
                }
            }
        }
    }
    for (tid, cover) in covers {
        if let Some(p) = c.tracks.get_mut(&tid) {
            if p.cover.is_none() { p.cover = Some(cover); }
        }
    }
}

fn fetch_catalog() -> Option<Catalog> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(concat!("yamusic-rs/", env!("CARGO_PKG_VERSION")))
        .build().ok()?;
    for url in [LIST_URL, FALLBACK_URL] {
        let resp = match client.get(url).send() {
            Ok(r) if r.status().is_success() => r,
            _ => continue,
        };
        let Ok(body) = resp.text() else { continue };
        let cat = parse_catalog(&body);
        if !cat.replacements.is_empty() && (!cat.tracks.is_empty() || !cat.albums.is_empty()) {
            return Some(cat);
        }
    }
    None
}

fn catalog_cached() -> Option<std::sync::Arc<Catalog>> {
    if !super::client::uncensor_enabled() { return None; }
    catalog_cached_any(true)
}

/// Read/fetch catalog. When `fetch` is false, only returns already-cached data.
fn catalog_cached_any(fetch: bool) -> Option<std::sync::Arc<Catalog>> {
    let now = Instant::now();
    if let Ok(g) = cache().lock() {
        if g.at.is_some_and(|at| now.duration_since(at) < TTL) {
            return Some(g.catalog.clone());
        }
        if !fetch && g.at.is_some() {
            return Some(g.catalog.clone());
        }
    }
    if !fetch { return None; }
    let fetched = fetch_catalog();
    let mut g = cache().lock().ok()?;
    if let Some(cat) = fetched {
        g.catalog = std::sync::Arc::new(cat);
        g.at = Some(Instant::now());
    } else if g.at.is_none() {
        g.at = Some(Instant::now());
    }
    Some(g.catalog.clone())
}

pub fn replacement_for(track_id: &str) -> Option<Replacement> {
    catalog_cached()?.replacements.get(track_id).cloned()
}

pub fn track_patch(track_id: &str) -> Option<TrackPatch> {
    catalog_cached()?.tracks.get(track_id).cloned()
}

pub fn album_patch(album_id: &str) -> Option<AlbumPatch> {
    catalog_cached()?.albums.get(album_id).cloned()
}

/// Все вставки (треки и альбомы) для страницы исполнителя, отсортированные по `popular`.
pub fn artist_insertions(artist_id: &str) -> Vec<String> {
    artist_insertions_with_index(artist_id)
        .into_iter()
        .map(|x| x.release_id)
        .collect()
}

/// Вставки треков для страницы исполнителя, отсортированные по `popular` из каталога.
pub fn artist_insertions_with_index(artist_id: &str) -> Vec<Insertion> {
    let Some(c) = catalog_cached() else { return Vec::new() };
    let Some(ins) = c.insertions.get(artist_id) else { return Vec::new() };
    let popular = c.artists.get(artist_id).map(|a| a.popular.as_slice()).unwrap_or(&[]);
    let rank = |x: &Insertion| popular.iter().position(|p| p == &x.release_id).unwrap_or(usize::MAX);
    let mut all = ins.albums.clone();
    all.extend(ins.tracks.iter().cloned());
    let mut seen = std::collections::HashSet::new();
    all.retain(|x| seen.insert(x.release_id.clone()));
    all.sort_by_key(|x| (rank(x), x.index.unwrap_or(i64::MAX)));
    all
}

pub fn artist_album_insertions(artist_id: &str) -> Vec<Insertion> {
    catalog_cached()
        .and_then(|c| c.insertions.get(artist_id).map(|i| i.albums.clone()))
        .unwrap_or_default()
}

pub fn artist_name(artist_id: &str) -> Option<String> {
    catalog_cached()?.artist_names.get(artist_id).cloned()
}

pub fn artist_cover(artist_id: &str) -> Option<String> {
    catalog_cached()?.artists.get(artist_id).and_then(|a| a.cover.clone())
}

pub fn all_volume_track_ids() -> Vec<String> {
    catalog_cached().map(|c| c.volume_track_ids.clone()).unwrap_or_default()
}

pub fn all_album_ids() -> Vec<String> {
    catalog_cached().map(|c| c.albums.keys().cloned().collect()).unwrap_or_default()
}

pub fn all_artist_ids() -> Vec<String> {
    catalog_cached().map(|c| c.insertions.keys().cloned().collect()).unwrap_or_default()
}

pub fn track_album_id(track_id: &str) -> Option<String> {
    catalog_cached()?.track_albums.get(track_id).cloned()
}

pub fn warm() {
    if !super::client::uncensor_enabled() { return; }
    std::thread::spawn(|| {
        let _ = catalog_cached();
    });
}

pub fn has_replacement(track_id: &str) -> bool {
    if !super::client::uncensor_enabled() { return false; }
    catalog_cached().is_some_and(|c| c.replacements.contains_key(track_id))
}

pub fn has_track_patch(track_id: &str) -> bool {
    if !super::client::uncensor_enabled() { return false; }
    catalog_cached().is_some_and(|c| c.tracks.contains_key(track_id) || c.replacements.contains_key(track_id))
}

pub fn is_uncensored_id(track_id: &str) -> bool {
    has_replacement(track_id) || has_track_patch(track_id)
}

/// Like `is_uncensored_id`, but ignores the FckCensor toggle.
/// Used for local-library classification so data remains stable when toggle is off.
pub fn is_deleted_like_track_id(track_id: &str) -> bool {
    catalog_cached_any(false).is_some_and(|c| c.replacements.contains_key(track_id) || c.tracks.contains_key(track_id))
        || catalog_cached().is_some_and(|c| c.replacements.contains_key(track_id) || c.tracks.contains_key(track_id))
}

pub fn is_uncensored_album_id(album_id: &str) -> bool {
    if !super::client::uncensor_enabled() { return false; }
    catalog_cached().is_some_and(|c| c.albums.contains_key(album_id))
}

pub fn is_uncensored_artist_id(artist_id: &str) -> bool {
    if !super::client::uncensor_enabled() { return false; }
    catalog_cached().is_some_and(|c| c.insertions.contains_key(artist_id))
}

/// Треки альбома по томам (плоский список).
pub fn album_track_ids(album_id: &str) -> Vec<String> {
    catalog_cached().and_then(|c| c.albums.get(album_id).map(|a| a.track_ids.clone())).unwrap_or_default()
}

pub fn album_volumes(album_id: &str) -> Vec<Vec<String>> {
    catalog_cached().and_then(|c| c.albums.get(album_id).map(|a| a.volumes.clone())).unwrap_or_default()
}

pub fn apply_album_patch(a: &mut super::Album) {
    let Some(p) = album_patch(&a.id) else { return };
    if let Some(title) = p.title { if !title.is_empty() { a.title = title; } }
    if let Some(cover) = p.cover { if !cover.is_empty() { a.cover = Some(cover); } }
    if let Some(year) = p.year { if year > 0 { a.year = Some(year); } }
    if let Some(artists) = p.artists.or(p.track_artists) {
        if !artists.is_empty() {
            a.artists = artists.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", ");
            a.artist_list = artists;
        }
    }
}

/// Применить патч к распарсенному треку.
pub fn apply_track_patch(t: &mut Track) {
    let Some(p) = track_patch(&t.id) else { return };
    if let Some(title) = &p.title { if !title.is_empty() { t.title = title.clone(); } }
    if let Some(version) = p.version { t.version = version; }
    if let Some(cover) = p.cover { if !cover.is_empty() { t.cover = Some(cover); } }
    if let Some(ms) = p.duration_ms.or_else(|| replacement_for(&t.id).and_then(|r| r.duration_ms)) {
        if ms > 0 { t.duration_ms = ms; }
    }
    if let Some(aid) = p.album_id.or_else(|| track_album_id(&t.id)) {
        if !aid.is_empty() {
            t.album_id = Some(aid.clone());
            if t.album_title.is_empty() {
                t.album_title = album_patch(&aid).and_then(|a| a.title).unwrap_or_default();
            }
        }
    }
    if let Some(artists) = p.artists {
        if !artists.is_empty() {
            t.artists = artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
            t.artist_list = artists;
        }
    }
    if has_replacement(&t.id) || p.title.is_some() {
        t.uncensored = true;
    }
}

/// Синтетический id удалённого трека из каталога замен.
pub fn is_synthetic_track_id(id: &str) -> bool {
    id.starts_with("60000000")
}

/// Можно ли построить трек из каталога, если Яндекс его не вернул.
/// Реальные id с одной лишь ссылкой на текст не подменяем: это существующие
/// цензурированные треки, их метаданные должны прийти от Яндекса.
fn can_synthesize(id: &str, has_rep: bool, p: &TrackPatch) -> bool {
    p.has_track_meta() || (is_synthetic_track_id(id) && has_rep)
}

/// Трек из каталога, которого нет в ответе Яндекса.
pub fn synthetic_track(id: &str) -> Option<Track> {
    if !super::client::uncensor_enabled() { return None; }
    let rep = replacement_for(id);
    let p = track_patch(id).unwrap_or_default();
    if !can_synthesize(id, rep.is_some(), &p) { return None; }
    let album_id = p.album_id.clone().or_else(|| track_album_id(id));
    let al = album_id.as_deref().and_then(album_patch);
    let artist_list = p.artists.clone().or_else(|| al.as_ref().and_then(|a| a.artists.clone()))
        .or_else(|| al.as_ref().and_then(|a| a.track_artists.clone())).unwrap_or_default();
    let artists = artist_list.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
    let cover = p.cover.clone().or_else(|| al.as_ref().and_then(|a| a.cover.clone()));
    let duration_ms = p.duration_ms
        .or_else(|| rep.as_ref().and_then(|r| r.duration_ms))
        .unwrap_or(0);
    Some(Track {
        queue_index: usize::MAX,
        playlist_slot: None,
        id: id.to_string(),
        album_id: album_id.clone(),
        title: p.title.clone().unwrap_or_else(|| format!("Трек {id}")),
        version: p.version.clone().unwrap_or_default(),
        artists,
        artist_list,
        duration_ms,
        cover: cover.as_deref().map(normalize_cover),
        cutout: None,
        explicit: false,
        uncensored: true,
        lyrics: super::lrclib_lyrics(),
        best: false,
        color: None,
        album_title: al.as_ref().and_then(|a| a.title.clone()).unwrap_or_default(),
        year: al.as_ref().and_then(|a| a.year),
        position: None,
        batch_id: String::new(),
        mood: None,
        kind: "music".into(),
        disk: None,
        pub_date: None,
        remember_position: false,
        stream_progress: None,
    })
}

/// Альбом из каталога для «пропавших» релизов.
pub fn synthetic_album(id: &str) -> Option<super::Album> {
    if !super::client::uncensor_enabled() { return None; }
    let p = album_patch(id)?;
    if p.is_empty() { return None; }
    let artist_list = p.artists.clone().or(p.track_artists.clone()).unwrap_or_default();
    let title = p.title.clone().unwrap_or_else(|| "Альбом".into());
    let cover = p.cover.clone().map(|c| if c.contains("://") { c } else { format!("https://{c}") });
    Some(super::Album {
        id: id.to_string(),
        title,
        artists: artist_list.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", "),
        year: p.year,
        kind: if p.track_ids.len() > 1 { "album".into() } else { "single".into() },
        cover,
        likes: 0,
        label: String::new(),
        label_id: None,
        artist_cover: None,
        artist_list,
        about: None,
    })
}

/// Позиция вставки по правилу `insertAt` из inject.js: отрицательный индекс считается от конца.
pub fn insert_at<T>(list: &mut Vec<T>, item: T, index: Option<i64>) {
    let len = list.len() as i64;
    let i = match index {
        Some(idx) if idx < 0 => len + idx + 1,
        Some(idx) => idx,
        None => len,
    };
    list.insert(i.clamp(0, len) as usize, item);
}

/// Привести строку к виду для поиска (как `normText` в inject.js).
pub fn norm_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for c in s.to_lowercase().chars() {
        let c = if c == 'ё' { 'е' } else { c };
        if c.is_alphanumeric() {
            out.push(c);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

/// Оценка совпадения: точное название = 0, начало = 1, остальное = 2.
pub fn match_score(key: &str, title: &str, words: &[String]) -> Option<u8> {
    let joined = words.join(" ");
    if !words.iter().all(|w| key.contains(w.as_str())) { return None; }
    if title == joined { Some(0) } else if title.starts_with(&joined) { Some(1) } else { Some(2) }
}

/// Множество id треков, у которых есть замена или метаданные в каталоге.
pub fn catalog_track_ids() -> HashSet<String> {
    catalog_cached().map(|c| {
        let mut ids: HashSet<String> = c.replacements.keys().cloned().collect();
        ids.extend(c.tracks.keys().cloned());
        ids
    }).unwrap_or_default()
}

fn fetch_dtos(api: &super::client::Api, path: &str, field: &str, ids: &[String]) -> Vec<Value> {
    let mut out = Vec::new();
    for chunk in ids.chunks(100) {
        let joined = chunk.join(",");
        let res = if field == "track-ids" {
            api.send(api.req(Method::POST, path).form(&[(field, joined)]))
        } else {
            api.get(path, &[(field, &joined)])
        };
        if let Ok(v) = res {
            if let Some(arr) = v.as_array() {
                out.extend(arr.iter().cloned());
            }
        }
    }
    out
}

fn build_search_index(api: &super::client::Api, c: &Catalog) -> SearchIndex {
    let mut ix = SearchIndex::default();

    // Треки: сначала метаданные из каталога, недостающие названия добираем из API.
    let mut track_ids: Vec<String> = c.volume_track_ids.clone();
    for (id, p) in &c.tracks {
        if !track_ids.contains(id) && (p.title.is_some() || p.artists.is_some()) {
            track_ids.push(id.clone());
        }
    }
    let need_api: Vec<String> = track_ids.iter().filter(|id| {
        c.tracks.get(*id).is_none_or(|p| p.title.is_none() || p.artists.is_none() || p.cover.is_none())
            && !id.starts_with("60000000")
    }).cloned().collect();
    let dto_by_id: HashMap<String, Value> = fetch_dtos(api, "/tracks", "track-ids", &need_api)
        .into_iter()
        .filter_map(|v| {
            let id = v.get("id").or_else(|| v.get("realId")).and_then(as_id)?;
            Some((id, v))
        })
        .collect();
    let mut seen = HashSet::new();
    for id in &track_ids {
        if !seen.insert(id.clone()) { continue; }
        let t = dto_by_id.get(id)
            .and_then(|d| parse_track(d))
            .or_else(|| synthetic_track(id));
        let Some(t) = t else { continue };
        let key = norm_text(&format!("{} {}", t.title, t.artists));
        let title = norm_text(&t.title);
        if key.is_empty() { continue; }
        ix.tracks.push(IndexItem { id: id.clone(), key, title, track: Some(t), album: None, artist: None });
    }

    // Альбомы: реальные DTO из API (включая удалённые) или синтетические из каталога.
    let album_ids: Vec<String> = c.albums.keys().cloned().collect();
    let album_dtos: HashMap<String, Value> = fetch_dtos(api, "/albums", "album-ids", &album_ids)
        .into_iter()
        .filter_map(|v| {
            let id = v.get("id").and_then(as_id)?;
            Some((id, v))
        })
        .collect();
    for id in &album_ids {
        let a = album_dtos.get(id)
            .and_then(|d| parse_album(d))
            .map(|mut a| { apply_album_patch(&mut a); a })
            .or_else(|| synthetic_album(id));
        let Some(a) = a else { continue };
        let key = norm_text(&format!("{} {}", a.title, a.artists));
        let title = norm_text(&a.title);
        if key.is_empty() { continue; }
        ix.albums.push(IndexItem { id: id.clone(), key, title, track: None, album: Some(a), artist: None });
    }

    // Исполнители: только те, что фигурируют во вставках; «призрачным» ставим счётчики из каталога.
    let artist_ids: Vec<String> = c.insertions.keys().filter(|id| id.chars().all(|ch| ch.is_ascii_digit())).cloned().collect();
    let artist_dtos: HashMap<String, Value> = fetch_dtos(api, "/artists", "artist-ids", &artist_ids)
        .into_iter()
        .filter_map(|v| {
            let id = v.get("id").and_then(as_id)?;
            Some((id, v))
        })
        .collect();
    for id in &artist_ids {
        let ins = c.insertions.get(id);
        let mut a = artist_dtos.get(id).and_then(parse_artist).unwrap_or(Artist {
            id: id.clone(),
            name: c.artist_names.get(id).cloned().unwrap_or_default(),
            cover: c.artists.get(id).and_then(|x| x.cover.clone()),
            color: None,
            tracks: 0,
            genres: Vec::new(),
        });
        if a.name.is_empty() {
            if let Some(name) = c.artist_names.get(id) { a.name = name.clone(); }
        }
        if a.name.is_empty() { continue; }
        if a.tracks == 0 {
            if let Some(ins) = ins { a.tracks = ins.tracks.len() as u64; }
        }
        let key = norm_text(&a.name);
        ix.artists.push(IndexItem { id: id.clone(), title: key.clone(), key, track: None, album: None, artist: Some(a) });
    }

    ix
}

/// Поисковый индекс «призрачных» сущностей из каталога замен, пересобирается при обновлении каталога.
pub fn search_index(api: &super::client::Api) -> Arc<SearchIndex> {
    let Some(cat) = catalog_cached() else { return Arc::new(SearchIndex::default()) };
    let slot = INDEX.get_or_init(|| Mutex::new(None));
    if let Ok(g) = slot.lock() {
        if let Some((built_for, ix)) = g.as_ref() {
            if Arc::ptr_eq(built_for, &cat) { return ix.clone(); }
        }
    }
    let ix = Arc::new(build_search_index(api, &cat));
    if let Ok(mut g) = slot.lock() {
        *g = Some((cat, ix.clone()));
    }
    ix
}

/// Поиск по индексу: `words` — нормализованные слова запроса, `limit` — максимум выдачи.
pub fn match_items(items: &[IndexItem], words: &[String], limit: usize) -> Vec<(IndexItem, u8)> {
    if words.is_empty() { return Vec::new(); }
    let joined = words.join(" ");
    let mut hits: Vec<(IndexItem, u8)> = items.iter()
        .filter_map(|e| {
            if !words.iter().all(|w| e.key.contains(w.as_str())) { return None; }
            let score = if e.title == joined { 0 } else if e.title.starts_with(&joined) { 1 } else { 2 };
            Some((e.clone(), score))
        })
        .collect();
    hits.sort_by_key(|(_, score)| *score);
    hits.truncate(limit);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_track_ids_template() {
        let body = r#"{"sources":[{"tracksStorages":[{"urlTemplate":"https://x.test/tracks/%%","trackIds":[123,{"id":456,"v":2,"durationMs":1000}]}]}]}"#;
        let c = parse_catalog(body);
        assert_eq!(c.replacements.get("123").unwrap().url, "https://x.test/tracks/123");
        assert_eq!(c.replacements.get("456").unwrap().url, "https://x.test/tracks/456?v=2");
        assert_eq!(c.tracks.get("456").unwrap().duration_ms, Some(1000));
    }

    #[test]
    fn parses_tracks_map() {
        let body = r#"{"sources":[{"tracksStorages":[{"urlTemplate":"https://x.test/tracks/%%","tracks":{"1":{"url":"77","v":3},"2":"https://cdn.test/a.mp3"}}]}]}"#;
        let c = parse_catalog(body);
        assert_eq!(c.replacements.get("1").unwrap().url, "https://x.test/tracks/77?v=3");
        assert_eq!(c.replacements.get("2").unwrap().url, "https://cdn.test/a.mp3");
    }

    #[test]
    fn parses_album_patch_and_track_albums() {
        let body = r#"{"sources":[{"albums":{"2000000001":{"title":"X","coverUri":"a/%%","volumes":[[{"id":"6001"},{"id":"6002"}]]}},"tracks":{"6001":{"title":"T1","artists":[{"id":1,"name":"A"}]},"6002":{"title":"T2","artists":[{"id":1,"name":"A"}]}}}]}"#;
        let c = parse_catalog(body);
        let a = c.albums.get("2000000001").unwrap();
        assert_eq!(a.title.as_deref(), Some("X"));
        assert_eq!(a.track_ids, vec!["6001".to_string(), "6002".to_string()]);
        assert_eq!(c.track_albums.get("6001").map(String::as_str), Some("2000000001"));
        assert_eq!(c.tracks.get("6001").unwrap().cover.as_deref(), Some("a/%%"));
        let ins = c.insertions.get("1").unwrap();
        assert_eq!(ins.tracks.len(), 2);
        assert_eq!(ins.albums.len(), 1);
        assert_eq!(c.albums.get("2000000001").unwrap().track_artists.as_ref().unwrap()[0].name, "A");
    }

    #[test]
    fn insertion_index_null_excludes_artist() {
        let body = r#"{"sources":[{"tracks":{"10":{"title":"A","artists":[{"id":7,"name":"X"}],"__fckCensor":{"insertionIndex":null}},"11":{"title":"B","artists":[{"id":7,"name":"X"}],"__fckCensor":{"insertionIndex":3}}}}]}"#;
        let c = parse_catalog(body);
        let ins = c.insertions.get("7").unwrap();
        assert_eq!(ins.tracks.len(), 1);
        assert_eq!(ins.tracks[0].release_id, "11");
        assert_eq!(ins.tracks[0].index, Some(3));
    }

    #[test]
    fn censored_live_tracks_are_not_synthesized_as_stubs() {
        let body = r#"{"sources":[{
            "tracksStorages":[{"urlTemplate":"https://x.test/tracks/%%","trackIds":[25319594,"600000001000097"]}],
            "tracks":{
                "25319594":{"__fckCensor":{"lyrics":"raw.githubusercontent.com/fcensor-data/FkCensorData/refs/heads/main/lyrics/25319594.lrc"}},
                "600000001000097":{"title":"Оригинал","artists":[{"id":7,"name":"Группа"}]}
            }
        }]}"#;
        let c = parse_catalog(body);
        let real = c.tracks.get("25319594").unwrap();
        let synth = c.tracks.get("600000001000097").unwrap();
        assert!(!can_synthesize("25319594", c.replacements.contains_key("25319594"), real));
        assert!(can_synthesize("600000001000097", c.replacements.contains_key("600000001000097"), synth));
    }

    #[test]
    fn insert_at_negative_counts_from_end() {
        let mut v = vec![1, 2, 3];
        insert_at(&mut v, 9, Some(-1));
        assert_eq!(v, vec![1, 2, 3, 9]);
        let mut v = vec![1, 2, 3];
        insert_at(&mut v, 9, Some(1));
        assert_eq!(v, vec![1, 9, 2, 3]);
    }

    /// Проверка на реальной базе: `FKC_LIST=... cargo test --lib parse_real_list`.
    #[test]
    fn parse_real_list() {
        let Ok(path) = std::env::var("FKC_LIST") else { return };
        let Ok(body) = std::fs::read_to_string(path) else { return };
        let c = parse_catalog(&body);
        assert!(c.replacements.len() > 3000, "replacements: {}", c.replacements.len());
        assert!(c.tracks.len() > 1700, "tracks: {}", c.tracks.len());
        assert!(c.albums.len() > 80, "albums: {}", c.albums.len());
        assert_eq!(c.artist_names.get("5330511").map(String::as_str), Some("FACE"));
        let ins = c.insertions.get("5330511").unwrap();
        assert!(ins.tracks.len() > 50, "FACE tracks: {}", ins.tracks.len());
        assert!(ins.albums.len() >= 8, "FACE albums: {}", ins.albums.len());
        assert_eq!(c.artists.get("5330511").unwrap().popular.len(), 35);
        assert_eq!(c.track_albums.get("600000001000046").map(String::as_str), Some("2000000004"));
        assert!(c.tracks.get("600000001000046").unwrap().title.is_some());
        assert!(c.tracks.get("600000001000046").unwrap().cover.is_some());
        let words = ["face".to_string()];
        assert!(super::match_items(&[super::IndexItem {
            id: "5330511".into(), key: "face".into(), title: "face".into(),
            track: None, album: None, artist: None,
        }], &words, 3).len() == 1);
    }
}
