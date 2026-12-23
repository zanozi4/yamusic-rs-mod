//! Неофициальный API Яндекс Музыки.

use base64::Engine as _;
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use reqwest::blocking::{Client, RequestBuilder};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::Sha256;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::client::{token_allowed, ANDROID_CLIENT, API_BASE as BASE, DESKTOP_CODECS, DESKTOP_SIGN_KEY, MP3_SALT, SIGN_KEY};

pub const WAVE: &str = "user:onyourwave";

pub type Res<T> = Result<T, String>;

/// Качество звука из настроек: 0 превосходное, 1 оптимальное, 2 экономичное.
pub static QUALITY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Экспериментальный режим воспроизведения. По умолчанию выключен.
pub static UNLOCK_PLUS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Автолайк: ставить «Мне нравится» каждому новому треку. Меню мода, без перезапуска.
pub static AUTO_LIKE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Тексты из LRCLib, когда Яндекс не отдаёт их. Меню мода, без перезапуска.
pub static LRCLIB_LYRICS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn plus_unlock() -> bool {
    UNLOCK_PLUS.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn lrclib_lyrics() -> bool {
    LRCLIB_LYRICS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Ссылка на картинку Яндекса: `uri` содержит `%%` вместо размера.
pub fn pic(uri: &str, size: u32) -> String {
    let uri = uri.trim_start_matches("https://").trim_start_matches("http://");
    // get-music-misc отдаёт только эти размеры, на остальные — 404.
    let size = if uri.contains("/get-music-misc/") {
        [30, 40, 50, 75, 80, 100, 150, 160, 200, 300, 400, 460, 600, 700, 800, 1000].into_iter().find(|&s| s >= size).unwrap_or(1000)
    } else {
        [50, 100, 200, 300, 400, 600, 1000].into_iter().find(|&s| s >= size).unwrap_or(1000)
    };
    format!("https://{}", uri.replace("%%", &format!("{size}x{size}")))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub id: String,
    pub name: String,
    pub cover: Option<String>,
    /// Фото без фона: телефон ставит его над названием трека в «Моей волне».
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub cutout: Option<String>,
}

#[derive(Clone, Debug)]
struct PlaylistSlot {
    revision: u64,
    index: usize,
    album: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Track {
    /// Ревизия и серверная позиция строки, выбранной пользователем.
    playlist_slot: Option<Box<PlaylistSlot>>,
    pub id: String,
    pub album_id: Option<String>,
    pub title: String,
    /// «Hardtekk», «Remix» — официальное приложение пишет её серым после названия.
    pub version: String,
    pub artists: String,
    pub artist_list: Vec<Named>,
    pub duration_ms: u64,
    pub cover: Option<String>,
    pub explicit: bool,
    pub lyrics: bool,
    pub color: Option<[u8; 3]>,
    /// Для тегов скачанного файла: альбом, год, номер трека.
    pub album_title: String,
    pub year: Option<u32>,
    pub position: Option<u32>,
    /// Пакет волны, из которого пришёл трек: с ним уходит фидбек по этому треку.
    pub batch_id: String,
    /// Оттенок и энергия трека: по ним «Моя волна» на телефоне красит фон.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub mood: Option<Mood>,
}

/// `trackParameters` из ответа API.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub struct Mood {
    pub hue: f32,
    pub energy: f32,
}

impl Track {
    /// "trackId:albumId" — такой формат ждут лайки и фидбек волны.
    pub fn full_id(&self) -> String {
        match &self.album_id {
            Some(a) => format!("{}:{}", self.id, a),
            None => self.id.clone(),
        }
    }

    pub fn cover_url(&self, size: u32) -> Option<String> {
        self.cover.as_deref().map(|c| pic(c, size))
    }
}

#[derive(Clone, Debug)]
pub struct Artist {
    pub id: String,
    pub name: String,
    pub cover: Option<String>,
    pub color: Option<[u8; 3]>,
}

#[derive(Clone, Debug)]
pub struct Album {
    pub id: String,
    pub title: String,
    pub artists: String,
    pub year: Option<u64>,
    pub kind: String,
    pub cover: Option<String>,
    pub likes: u64,
    pub label: String,
    pub artist_cover: Option<String>,
    pub artist_list: Vec<Named>,
}

#[derive(Clone, Debug)]
pub struct Playlist {
    pub uid: String,
    pub kind: String,
    pub title: String,
    pub owner: String,
    pub covers: Vec<String>,
    pub description: String,
    /// "2026-10-11T09:24:09+00:00"
    pub modified: String,
    pub color: Option<[u8; 3]>,
    pub likes: u64,
    /// Логин владельца — им адресуется плейлист в коде для вставки.
    pub login: String,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub track_count: u64,
}

#[derive(Clone, Debug)]
pub struct TopArtist {
    pub artist: Artist,
    pub seconds: u64,
    pub position: u32,
    /// same, up, down, new
    pub progress: String,
}

/// Блоки страницы «Коллекция» — те же источники, что у официального приложения.
#[derive(Clone, Debug, Default)]
pub struct Collection {
    pub likes_count: u64,
    pub likes_cover: Option<String>,
    pub likes_preview: Vec<Track>,
    pub top_artists: Vec<TopArtist>,
    pub playlist_tabs: Vec<(String, Vec<Playlist>)>,
    pub album_tabs: Vec<(String, Vec<Album>)>,
}

/// Вайб на колесе «Моей волны».
#[derive(Clone, Debug)]
pub struct WheelItem {
    pub name: String,
    pub description: String,
    pub cover: Option<String>,
    pub round: bool,
    pub seeds: Vec<String>,
    /// Цвет обложки: по его оттенку телефонный клиент красит подложку карточки.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub color: Option<[u8; 3]>,
}

impl WheelItem {
    /// Станция ротора для карточки; None — обычная «Моя волна».
    pub fn station(&self) -> Option<String> {
        let seed = self.seeds.first().filter(|s| s.as_str() != WAVE)?;
        Some(match seed.split_once(':') {
            Some(("artist-tracks", id)) => format!("artist:{id}"),
            _ => seed.clone(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct Pin {
    pub title: String,
    pub subtitle: String,
    pub cover: Option<String>,
    pub round: bool,
    /// album:ID, playlist:UID:KIND, artist:ID, station:STATION
    pub target: String,
}

impl Playlist {
    pub fn seed(&self) -> String {
        format!("playlist:{}_{}", self.uid, self.kind)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Search {
    pub tracks: Vec<Track>,
    pub artists: Vec<Artist>,
    pub albums: Vec<Album>,
    pub playlists: Vec<Playlist>,
}

/// Строка синхронного текста: с какой секунды и до какой (до метки следующей строки).
#[derive(Clone, Debug, PartialEq)]
pub struct SyncLine {
    pub from: f32,
    pub to: Option<f32>,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct Lyrics {
    /// Пустой текст — проигрыш: строка есть, но не видна.
    pub synced: Vec<SyncLine>,
    /// Правообладатель текста («Источник: …»).
    pub source: String,
    pub text: Vec<String>,
    pub writers: String,
}

/// Запись из открытой базы LRCLib. Используется как fallback, когда сервер не отдал свой текст.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrclibRecord {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    track_name: String,
    #[serde(default)]
    artist_name: String,
    #[serde(default)]
    album_name: String,
    #[serde(default)]
    duration: f64,
    #[serde(default)]
    instrumental: bool,
    #[serde(default)]
    plain_lyrics: Option<String>,
    #[serde(default)]
    synced_lyrics: Option<String>,
}

/// Откуда брать следующий пакет волны.
pub enum WaveSession {
    New,
    Next(String),
    Clone(String),
}

pub struct Batch {
    pub tracks: Vec<Track>,
    pub liked: Vec<String>,
    pub batch_id: String,
    /// Сессия ротора, в которой получены треки (пусто — старый API станций).
    pub session: String,
}

#[derive(Clone, Debug)]
pub struct Account {
    pub uid: String,
    pub login: String,
    pub has_plus: bool,
}

/// Ссылка на файл. `key` — ключ расшифровки потока, у обычных ссылок его нет.
#[derive(Clone, Debug)]
pub struct StreamInfo {
    pub url: String,
    pub key: Option<String>,
    pub codec: String,
}

impl StreamInfo {
    fn plain(url: String) -> Self {
        StreamInfo { url, key: None, codec: String::new() }
    }
}

#[derive(Clone)]
pub struct Api {
    http: Client,
    token: String,
}

fn s(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub(crate) fn str_of(v: &Value, key: &str) -> String {
    s(v.get(key)).unwrap_or_default()
}

pub(crate) fn hex_color(v: Option<&Value>) -> Option<[u8; 3]> {
    let h = v?.as_str()?.trim_start_matches('#');
    if h.len() != 6 {
        return None;
    }
    let n = u32::from_str_radix(h, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

fn artists_of(v: &Value) -> Vec<Named> {
    v.get("artists")
        .and_then(|a| a.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    Some(Named {
                        id: s(x.get("id")).unwrap_or_default(),
                        name: x.get("name")?.as_str()?.to_string(),
                        cover: x.pointer("/cover/uri").and_then(|u| u.as_str()).map(String::from),
                        cutout: x.pointer("/cutoutCover/uri").and_then(|u| u.as_str()).map(String::from),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn join_names(a: &[Named]) -> String {
    a.iter().map(|n| n.name.as_str()).collect::<Vec<_>>().join(", ")
}

fn playlist_entry_track(item: &Value, mut track: Track, revision: Option<u64>, index: usize) -> Track {
    track.playlist_slot = revision.map(|revision| Box::new(PlaylistSlot { revision, index, album: s(item.get("albumId")) }));
    track
}

fn playlist_remove_index(list: &Value, track: &Track) -> Res<usize> {
    let items = list.get("tracks").and_then(Value::as_array).ok_or("нет списка треков")?;
    let slot = track.playlist_slot.as_ref().ok_or("Нет ревизии показанного плейлиста. Обновите список")?;
    if list.get("revision").and_then(Value::as_u64) != Some(slot.revision) {
        return Err("Плейлист изменился. Выберите трек ещё раз после обновления".into());
    }
    let item = items.get(slot.index).ok_or("трек уже отсутствует в плейлисте")?;
    let id = s(item.get("id")).or_else(|| s(item.pointer("/track/id")));
    if id.as_ref() != Some(&track.id) || s(item.get("albumId")) != slot.album {
        return Err("Запись плейлиста изменилась. Обновите список".into());
    }
    Ok(slot.index)
}

#[cfg(test)]
#[test]
fn removal_uses_unfiltered_server_order() {
    let track = parse_track(&json!({"id": 7, "title": "A"})).unwrap();
    let list = json!({"revision":12,"tracks":[{"id":1,"available":false},{"id":7,"albumId":3},{"id":7,"albumId":3}]});
    let selected = playlist_entry_track(&list["tracks"][2], track.clone(), Some(12), 2);
    assert_eq!(playlist_remove_index(&list, &selected), Ok(2));
    let mut changed = list.clone();
    changed["revision"] = json!(13);
    assert!(playlist_remove_index(&changed, &selected).is_err());
    assert!(playlist_remove_index(&list, &track).is_err());

}

pub(crate) fn parse_track(v: &Value) -> Option<Track> {
    if v.get("available").and_then(|x| x.as_bool()) == Some(false) {
        return None;
    }
    let id = s(v.get("id"))?;
    let title = v.get("title")?.as_str()?.to_string();
    let version = str_of(v, "version");
    let artist_list = artists_of(v);
    let album = v.get("albums").and_then(|a| a.as_array()).and_then(|a| a.first());
    let li = v.get("lyricsInfo");
    let flag = |k: &str| li.and_then(|l| l.get(k)).and_then(|x| x.as_bool()).unwrap_or(false);
    let music = ["isPodcast", "isAudiobook", "isUGC"]
        .iter()
        .all(|k| v.get(*k).and_then(|x| x.as_bool()) != Some(true))
        && matches!(v.get("type").and_then(|x| x.as_str()), None | Some("music") | Some("track"));
    Some(Track {
        playlist_slot: None,
        id,
        album_id: album.and_then(|a| s(a.get("id"))),
        title,
        version,
        artists: join_names(&artist_list),
        artist_list,
        duration_ms: v.get("durationMs").and_then(|d| d.as_u64()).unwrap_or(0),
        cover: v.get("coverUri").and_then(|c| c.as_str()).map(String::from),
        explicit: v.get("contentWarning").and_then(|c| c.as_str()) == Some("explicit")
            || v.get("explicit").and_then(|c| c.as_bool()).unwrap_or(false),
        // С LRCLib кнопка текста нужна даже когда сервер вернул
        // `hasAvailable*Lyrics: false` — текст попробуем найти сами.
        lyrics: flag("hasAvailableSyncLyrics") || flag("hasAvailableTextLyrics") || (lrclib_lyrics() && music),
        color: hex_color(v.pointer("/derivedColors/average")),
        album_title: album.map(|a| str_of(a, "title")).unwrap_or_default(),
        year: album.and_then(|a| a.get("year")).and_then(|y| y.as_u64()).map(|y| y as u32),
        position: album.and_then(|a| a.pointer("/trackPosition/index")).and_then(|y| y.as_u64()).map(|y| y as u32),
        batch_id: String::new(),
        mood: mood_of(v),
    })
}

fn mood_of(v: &Value) -> Option<Mood> {
    let p = v.get("trackParameters")?;
    let f = |k: &str| p.get(k).and_then(|x| x.as_f64()).map(|x| x as f32);
    Some(Mood { hue: f("hue")?, energy: f("energy").unwrap_or(0.5) })
}

pub(crate) fn parse_artist(v: &Value) -> Option<Artist> {
    Some(Artist {
        id: s(v.get("id"))?,
        name: v.get("name")?.as_str()?.to_string(),
        cover: v
            .pointer("/cover/uri")
            .or_else(|| v.get("ogImage"))
            .and_then(|u| u.as_str())
            .map(String::from),
        color: hex_color(v.pointer("/derivedColors/average")),
    })
}

pub(crate) fn parse_album(v: &Value) -> Option<Album> {
    let artist_list = artists_of(v);
    Some(Album {
        id: s(v.get("id"))?,
        title: v.get("title")?.as_str()?.to_string(),
        artists: join_names(&artist_list),
        artist_list,
        year: v
            .get("year")
            .and_then(|y| y.as_u64())
            .or_else(|| v.get("releaseDate").and_then(|d| d.as_str()).and_then(|d| d.get(..4)).and_then(|y| y.parse().ok())),
        kind: s(v.get("type")).or_else(|| s(v.get("albumType"))).unwrap_or_default(),
        cover: v
            .get("coverUri")
            .or_else(|| v.pointer("/cover/uri"))
            .and_then(|c| c.as_str())
            .map(String::from),
        likes: v.get("likesCount").and_then(|c| c.as_u64()).unwrap_or(0),
        label: v.pointer("/labels/0/name").and_then(|l| l.as_str()).unwrap_or("").to_string(),
        artist_cover: v.pointer("/artists/0/cover/uri").and_then(|u| u.as_str()).map(String::from),
    })
}

pub(crate) fn parse_playlist(v: &Value) -> Option<Playlist> {
    let cover = v.get("cover");
    let mut covers: Vec<String> = Vec::new();
    if let Some(c) = cover {
        if let Some(u) = c.get("uri").and_then(|u| u.as_str()) {
            covers.push(u.to_string());
        } else if let Some(items) = c.get("itemsUri").and_then(|i| i.as_array()) {
            covers.extend(items.iter().filter_map(|i| i.as_str()).take(4).map(String::from));
        }
    }
    if covers.is_empty() {
        if let Some(og) = v.get("ogImage").and_then(|o| o.as_str()) {
            covers.push(og.to_string());
        }
    }
    let owner = v.get("owner");
    Some(Playlist {
        uid: s(v.get("uid")).or_else(|| s(owner?.get("uid")))?,
        kind: s(v.get("kind"))?,
        title: str_of(v, "title"),
        owner: owner.map(|o| str_of(o, "name")).filter(|n| !n.is_empty()).or_else(|| owner.map(|o| str_of(o, "login"))).unwrap_or_default(),
        covers,
        description: str_of(v, "description"),
        modified: str_of(v, "modified"),
        color: hex_color(v.pointer("/derivedColors/average")),
        likes: v.get("likesCount").and_then(|c| c.as_u64()).unwrap_or(0),
        login: owner.map(|o| str_of(o, "login")).unwrap_or_default(),
        track_count: v.get("trackCount").and_then(|c| c.as_u64()).unwrap_or(0),
    })
}

static LANG: std::sync::RwLock<String> = std::sync::RwLock::new(String::new());

/// «Меньше ИИ»: оригинал шлёт его заголовком в запросах сессий ротора.
pub static LESS_AI: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// «Треки 18+»: выключено — новая сессия волны просит без них (`allowExplicit`), а плеер
/// пропускает треки с пометкой E, как оригинал с фильтром очереди.
pub static ALLOW_EXPLICIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// «Добавлять треки в конец плейлиста».
pub static ADD_TO_END: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn allow_explicit() -> bool {
    ALLOW_EXPLICIT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Время для фидбека сессий — ISO 8601 в UTC, как `new Date().toISOString()`.
pub fn iso_now() -> String {
    let d = now();
    let secs = d.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Дата из числа дней с 1970-01-01 (алгоритм civil_from_days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        d.subsec_millis()
    )
}

/// Фидбек сессии ротора: radioStarted / trackStarted / trackFinished / skip.
pub fn session_event(
    kind: &str,
    track: Option<&str>,
    played: Option<f64>,
    length: Option<f64>,
    batch_id: &str,
    from: &str,
) -> Value {
    let mut event = json!({ "type": kind, "timestamp": iso_now() });
    if kind == "radioStarted" {
        event["from"] = json!(from);
    }
    if let Some(t) = track {
        event["trackId"] = json!(t);
    }
    if let Some(p) = played {
        event["totalPlayedSeconds"] = json!(p);
    }
    if let Some(l) = length {
        event["trackLengthSeconds"] = json!(l);
    }
    let mut body = json!({ "event": event, "from": from });
    if !batch_id.is_empty() && kind != "radioStarted" {
        body["batchId"] = json!(batch_id);
    }
    body
}

fn parse_batch(v: &Value, session: String) -> Res<Batch> {
    let batch_id = str_of(v, "batchId");
    let mut tracks = Vec::new();
    let mut liked = Vec::new();
    let mut only_promo = true;
    for it in v.get("sequence").and_then(|s| s.as_array()).into_iter().flatten() {
        let Some(raw) = it.get("track") else { continue };
        // Рекламные вставки в рекомендациях не добавляем в очередь и не отправляем в фидбек.
        if raw.get("title").and_then(|t| t.as_str()) == Some("Промокод Upgrade") {
            continue;
        }
        only_promo = false;
        if let Some(mut t) = parse_track(raw) {
            t.batch_id = batch_id.clone();
            if it.get("liked").and_then(|x| x.as_bool()) == Some(true) {
                liked.push(t.id.clone());
            }
            tracks.push(t);
        }
    }
    if tracks.is_empty() {
        return Err(if only_promo {
            "волна вернула только рекламные записи — попробуйте обновить её позже".into()
        } else {
            "волна вернула пустой список".into()
        });
    }
    Ok(Batch { tracks, liked, batch_id, session })
}

/// Язык ответов сервера (названия блоков, описания).
pub fn set_lang(l: &str) {
    *LANG.write().unwrap() = l.to_string();
}

fn lang() -> String {
    let l = LANG.read().unwrap();
    if l.is_empty() { "ru".into() } else { l.clone() }
}

/// Дата релиза по Москве: «13 октября 2026 г.».
fn release_date(iso: &str) -> String {
    const MONTHS: [&str; 12] = [
        "января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря",
    ];
    let n = |r: std::ops::Range<usize>| iso.get(r).and_then(|s| s.parse::<u32>().ok());
    let (Some(mut y), Some(mut m), Some(mut d)) = (n(0..4), n(5..7), n(8..10)) else { return String::new() };
    if !(1..=12).contains(&m) {
        return String::new();
    }
    if n(11..13).unwrap_or(0) + 3 >= 24 {
        let days = match m {
            2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        d += 1;
        if d > days {
            d = 1;
            m += 1;
            if m > 12 {
                m = 1;
                y += 1;
            }
        }
    }
    format!("{d} {} {y} г.", MONTHS[m as usize - 1])
}

/// Карточка альбома в сетке: под названием исполнители и «2026 · Сингл».
pub fn album_card(a: &Album) -> Card {
    let year = a.year.map(|y| y.to_string()).unwrap_or_default();
    let kind = album_kind_word(&a.kind);
    Card {
        title: a.title.clone(),
        subtitle: a.artists.clone(),
        year: match (year.is_empty(), kind) {
            (_, "Альбом") => year,
            (true, k) => k.to_string(),
            (false, k) => format!("{year} · {k}"),
        },
        likes: None,
        covers: a.cover.iter().cloned().collect(),
        round: false,
        explicit: false,
        target: format!("album:{}", a.id),
    }
}

pub fn playlist_card(p: &Playlist) -> Card {
    Card {
        title: p.title.clone(),
        subtitle: String::new(),
        year: String::new(),
        likes: None,
        covers: p.covers.clone(),
        round: false,
        explicit: false,
        target: format!("playlist:{}:{}", p.uid, p.kind),
    }
}

pub fn artist_card(a: &Artist) -> Card {
    Card {
        title: a.name.clone(),
        subtitle: String::new(),
        year: String::new(),
        likes: None,
        covers: a.cover.iter().cloned().collect(),
        round: true,
        explicit: false,
        target: format!("artist:{}", a.id),
    }
}

/// Блок «Новый релиз» исполнителя: `{ release: { album, artists, releaseDate } }`.
fn release_card(v: &Value) -> Option<Card> {
    let rel = v.get("release")?;
    let al = merged(rel, "album")?;
    let a = parse_album(&al)?;
    let meta: Vec<String> = [release_date(&str_of(rel, "releaseDate")), album_kind_word(&a.kind).to_string()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    Some(Card {
        title: a.title.clone(),
        subtitle: a.artists.clone(),
        year: meta.join(" · "),
        likes: None,
        covers: a.cover.iter().cloned().collect(),
        round: false,
        explicit: false,
        target: format!("album:{}", a.id),
    })
}

pub fn album_kind_word(kind: &str) -> &'static str {
    match kind {
        "single" => "Сингл",
        "compilation" => "Сборник",
        "podcast" => "Подкаст",
        "audiobook" => "Аудиокнига",
        _ => "Альбом",
    }
}

fn parse_pin(v: &Value) -> Option<Pin> {
    let d = v.get("data")?;
    let cover = |p: &str| d.pointer(p).and_then(|u| u.as_str()).map(String::from);
    Some(match v.get("type")?.as_str()? {
        "album_item" => Pin {
            title: str_of(d, "title"),
            subtitle: album_kind_word(&str_of(d, "albumType")).into(),
            cover: cover("/cover/uri"),
            round: false,
            target: format!("album:{}", s(d.get("id"))?),
        },
        "playlist_item" => Pin {
            title: str_of(d, "title"),
            subtitle: "Плейлист".into(),
            cover: cover("/cover/uri"),
            round: false,
            target: format!("playlist:{}:{}", s(d.get("uid"))?, s(d.get("kind"))?),
        },
        "artist_item" => Pin {
            title: str_of(d, "name"),
            subtitle: "Артист".into(),
            cover: cover("/cover/uri"),
            round: true,
            target: format!("artist:{}", s(d.get("id"))?),
        },
        "wave_item" => Pin {
            title: str_of(d, "title"),
            subtitle: str_of(d, "header"),
            cover: cover("/backgroundImageUrl").or_else(|| cover("/agent/cover/uri")),
            round: true,
            target: format!("station:{}", str_of(d, "stationId")),
        },
        other => {
            crate::config::log(format!("закреп неизвестного типа {other}"));
            return None;
        }
    })
}

/// В блоках лендинга исполнители и дата релиза лежат рядом с сущностью, а не внутри неё.
pub(crate) fn merged(data: &Value, key: &str) -> Option<Value> {
    let mut v = data.get(key)?.clone();
    if let Some(obj) = v.as_object_mut() {
        for k in ["artists", "releaseDate", "likesCount", "trackCount"] {
            if !obj.contains_key(k) {
                if let Some(x) = data.get(k) {
                    obj.insert(k.to_string(), x.clone());
                }
            }
        }
    }
    Some(v)
}

/// Карточка из блока лендинга: альбом, плейлист, исполнитель, подборка.
#[derive(Clone, Debug)]
pub struct Card {
    pub title: String,
    pub subtitle: String,
    pub year: String,
    pub likes: Option<u64>,
    pub covers: Vec<String>,
    pub round: bool,
    pub explicit: bool,
    /// album:ID, playlist:UID:KIND, artist:ID, tag:ID
    pub target: String,
}

pub fn parse_card(it: &Value) -> Option<Card> {
    let d = it.get("data")?;
    let explicit = |v: &Value| v.get("contentWarning").and_then(|c| c.as_str()) == Some("explicit");
    Some(match it.get("type")?.as_str()? {
        "album_item" => {
            let v = merged(d, "album")?;
            let a = parse_album(&v)?;
            Card {
                title: a.title.clone(),
                subtitle: a.artists.clone(),
                year: a.year.map(|y| y.to_string()).unwrap_or_default(),
                likes: None,
                covers: a.cover.iter().cloned().collect(),
                round: false,
                explicit: explicit(&v),
                target: format!("album:{}", a.id),
            }
        }
        "liked_playlist_item" | "playlist_item" => {
            let v = merged(d, "playlist")?;
            let p = parse_playlist(&v)?;
            Card {
                title: p.title.clone(),
                subtitle: String::new(),
                year: String::new(),
                likes: d.get("likesCount").and_then(|x| x.as_u64()),
                covers: p.covers.clone(),
                round: false,
                explicit: false,
                target: format!("playlist:{}:{}", p.uid, p.kind),
            }
        }
        "artist_item" => {
            let a = parse_artist(d.get("artist")?)?;
            Card {
                title: a.name.clone(),
                subtitle: String::new(),
                year: String::new(),
                likes: None,
                covers: a.cover.iter().cloned().collect(),
                round: true,
                explicit: false,
                target: format!("artist:{}", a.id),
            }
        }
        "track_item" => {
            let t = parse_track(d.get("track")?)?;
            Card {
                title: t.title.clone(),
                subtitle: t.artists.clone(),
                year: String::new(),
                likes: None,
                covers: t.cover.iter().cloned().collect(),
                round: false,
                explicit: t.explicit,
                target: match &t.album_id {
                    Some(a) => format!("album:{a}"),
                    None => format!("track:{}", t.id),
                },
            }
        }
        "mix_card_item" => Card {
            title: str_of(d, "title"),
            subtitle: String::new(),
            year: String::new(),
            likes: None,
            covers: d
                .get("covers")
                .and_then(|c| c.as_array())
                .map(|a| a.iter().filter_map(|c| c.get("uri")?.as_str().map(String::from)).collect())
                .unwrap_or_default(),
            round: false,
            explicit: false,
            target: format!("tag:{}", d.pointer("/action/weblink").and_then(|w| w.as_str()).unwrap_or("").trim_start_matches("/tag/")),
        },
        _ => return None,
    })
}

fn cards(v: &Value) -> Vec<Card> {
    v.get("items").and_then(|i| i.as_array()).map(|a| a.iter().filter_map(parse_card).collect()).unwrap_or_default()
}

/// Строка чарта: трек, место и движение.
#[derive(Clone, Debug)]
pub struct ChartTrack {
    pub track: Track,
    pub position: u32,
    /// same, up, down, new
    pub progress: String,
}

/// Страница поиска до ввода запроса — блоки скелета `Search`.
#[derive(Clone, Debug, Default)]
pub struct SearchLanding {
    pub suggestions: Vec<String>,
    pub mixes: Vec<Card>,
    pub missed: Vec<Card>,
    pub new_playlists: Vec<Card>,
    pub chart: Vec<ChartTrack>,
    pub history: Vec<Card>,
}

/// Страница исполнителя — блоки скелета `artist_web`.
#[derive(Clone, Debug, Default)]
pub struct ArtistFull {
    pub id: String,
    pub name: String,
    pub cover: Option<String>,
    pub color: Option<[u8; 3]>,
    pub listeners: Option<u64>,
    pub popular: Vec<Track>,
    pub familiar_tracks: u64,
    pub familiar_albums: u64,
    pub studio: Vec<Card>,
    pub albums: Vec<Card>,
    pub playlists: Vec<Card>,
    pub compilations: Vec<Card>,
    pub similar: Vec<Card>,
    pub release: Option<Card>,
}

fn tabs<T>(v: &Value, key: &str, f: fn(&Value) -> Option<T>) -> Vec<(String, Vec<T>)> {
    v.get("tabs")
        .and_then(|t| t.as_array())
        .map(|tabs| {
            tabs.iter()
                .map(|t| {
                    let items = t
                        .get("items")
                        .and_then(|i| i.as_array())
                        .map(|a| a.iter().filter_map(|i| f(&merged(i.get("data")?, key)?)).collect())
                        .unwrap_or_default();
                    (str_of(t, "title"), items)
                })
                .filter(|(_, items): &(String, Vec<T>)| !items.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn parse_top_artist(v: &Value) -> Option<TopArtist> {
    Some(TopArtist {
        artist: parse_artist(v.get("artist")?)?,
        seconds: v.get("listenTimeSeconds").and_then(|x| x.as_u64()).unwrap_or(0),
        position: v.pointer("/top/position").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
        progress: v.pointer("/top/progress").and_then(|x| x.as_str()).unwrap_or("same").to_string(),
    })
}

fn results<T>(v: &Value, key: &str, f: fn(&Value) -> Option<T>) -> Vec<T> {
    v.pointer(&format!("/{key}/results"))
        .and_then(|r| r.as_array())
        .map(|a| a.iter().filter_map(f).collect())
        .unwrap_or_default()
}

/// Метка `[мм:сс.сс]` или `[чч:мм:сс.сс]` в секундах.
fn lrc_stamp(content: &str) -> Option<f32> {
    let parts: Vec<&str> = content.split(':').collect();
    let (h, m, sec) = match parts.len() {
        2 => ("0", parts[0], parts[1]),
        3 => (parts[0], parts[1], parts[2]),
        _ => return None,
    };
    let h: f32 = h.replace(',', ".").parse().ok()?;
    let m: f32 = m.replace(',', ".").parse().ok()?;
    let sec = sec.replace(',', ".");
    let (whole, frac) = sec.split_once('.').unwrap_or((&sec, ""));
    let whole: f32 = if whole.is_empty() { 0.0 } else { whole.parse().ok()? };
    let frac: f32 = if frac.is_empty() { 0.0 } else { format!("0.{frac}").parse().ok()? };
    Some(h * 3600.0 + m * 60.0 + whole + frac)
}

/// LRCLib часто присылает word-sync теги `<00:12.34>` прямо внутри строки. Плееру они не нужны:
/// «рулетка» работает по строчным таймкодам, а теги были бы видны как мусор в тексте.
fn strip_word_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '<' {
            out.push(c);
            continue;
        }
        let mut inner = String::new();
        let mut closed = false;
        for c2 in chars.by_ref() {
            if c2 == '>' {
                closed = true;
                break;
            }
            inner.push(c2);
        }
        let word_tag = closed
            && inner.contains(':')
            && inner.chars().all(|x| x.is_ascii_digit() || matches!(x, ':' | '.' | ','));
        if word_tag {
            continue;
        }
        out.push('<');
        out.push_str(&inner);
        if closed {
            out.push('>');
        }
    }
    out
}

/// Приводит LRC к тому виду, который понимает наш `SyncLyrics`: одна метка `[мм:сс.сс]`
/// в начале строки, без enhanced-тегов, метаданных и лишних меток подряд.
fn lrc_line(raw: &str) -> Option<(f32, String, bool)> {
    let clean = strip_word_tags(raw.trim_start_matches('\u{feff}'));
    let mut stamp = None;
    let mut text = String::with_capacity(clean.len());
    let mut chars = clean.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '[' {
            text.push(c);
            continue;
        }
        let mut inner = String::new();
        let mut closed = false;
        for c2 in chars.by_ref() {
            if c2 == ']' {
                closed = true;
                break;
            }
            inner.push(c2);
        }
        if closed {
            if let Some(t) = lrc_stamp(&inner) {
                if stamp.is_none() {
                    stamp = Some(t);
                }
            }
        } else {
            text.push('[');
            text.push_str(&inner);
        }
    }
    let had_space = text.chars().any(char::is_whitespace);
    Some((stamp?, text.trim().to_string(), had_space))
}

fn sanitize_lrc(text: &str) -> String {
    text.lines()
        .filter_map(lrc_line)
        .map(|(from, line, had_space)| {
            // Пустая строка с пробелом — пауза между фразами; без пробела метку
            // оставляем на месте как конец предыдущей строки, но в модель не добавляем.
            let line = if line.is_empty() && had_space { " " } else { &line };
            let min = (from / 60.0).floor() as u32;
            let sec = from - min as f32 * 60.0;
            format!("[{min:02}:{sec:05.2}]{line}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// LRC как у оригинала: берётся первая метка строки, конец строки — метка следующей
/// (в том числе пустой `[мм:сс.сс]` без текста), у последней конца может не быть.
fn parse_lrc(text: &str) -> Vec<SyncLine> {
    fn stamp(line: &str) -> Option<(f32, &str)> {
        let rest = line.trim_start().strip_prefix('[')?;
        let end = rest.find(']')?;
        let (m, sec) = rest[..end].split_once(':')?;
        let m: f32 = if m.is_empty() { 0.0 } else { m.parse().ok()? };
        let sec: f32 = if sec.is_empty() { 0.0 } else { sec.parse().ok()? };
        Some((m * 60.0 + sec, &rest[end + 1..]))
    }
    let clean = sanitize_lrc(text);
    let tagged: Vec<(f32, &str)> = clean.lines().filter_map(stamp).collect();
    let mut out = Vec::new();
    for (i, (from, rest)) in tagged.iter().enumerate() {
        if rest.is_empty() {
            continue;
        }
        out.push(SyncLine { from: *from, to: tagged.get(i + 1).map(|n| n.0), text: rest.trim().to_string() });
    }
    out
}

/// Сервер иногда отвечает 200 с короткой служебной плашкой вместо текста: такой ответ
/// уходит в fallback, а не показывается пользователю как синхронный текст.
fn yandex_paywall(text: &str) -> bool {
    let low = text.to_lowercase();
    const MARKS: [&str; 5] = [
        "подключите подписку",
        "подписку на плюс",
        "оформите подписку",
        "чтобы видеть тексты песен",
        "тексты песен доступны по подписке",
    ];
    if !MARKS.iter().any(|m| low.contains(m)) {
        return false;
    }
    // Настоящий текст не состоит из одной короткой строки с «концом» на 59:59.
    let meaningful = text.lines().filter(|l| !l.trim().is_empty()).count();
    meaningful <= 2 && text.chars().count() < 200
}

/// Сравнение названий без регистра и пунктуации; `ё` приравнивается к `е`.
fn lrclib_norm(s: &str) -> String {
    let folded: String = s
        .chars()
        .map(|c| match c {
            'ё' | 'Ё' => 'е',
            'é' | 'É' | 'è' | 'È' | 'ê' | 'Ê' => 'e',
            'à' | 'À' => 'a',
            _ => c,
        })
        .collect();
    folded
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

struct LrclibCandidate {
    rec: LrclibRecord,
    score: i32,
    artist: bool,
    title: bool,
    duration_diff: Option<f32>,
}

/// Скоринг кандидата: чтобы не подхватить чужую песню с таким же названием, исполнитель
/// и длительность важны не меньше самого текста.
fn lrclib_score(rec: &LrclibRecord, track: &Track) -> LrclibCandidate {
    let name = lrclib_norm(&rec.track_name);
    let mut titles = vec![lrclib_norm(&track.title)];
    if !track.version.is_empty() {
        let with_version = lrclib_norm(&format!("{} {}", track.title, track.version));
        if !titles.contains(&with_version) {
            titles.push(with_version);
        }
    }
    let mut title = false;
    let mut score = 0;
    if titles.iter().any(|t| t == &name) {
        title = true;
        score += 100;
    } else if !name.is_empty() && titles.iter().any(|t| !t.is_empty() && (t.contains(&name) || name.contains(t))) {
        score += 40;
    }

    let record_artist = lrclib_norm(&rec.artist_name);
    let artists: Vec<String> = track
        .artist_list
        .iter()
        .map(|a| lrclib_norm(&a.name))
        .filter(|a| !a.is_empty())
        .collect();
    let artist = !record_artist.is_empty() && artists.iter().any(|a| a == &record_artist);
    if artist {
        score += 60;
    } else if artists.iter().any(|a| {
        !record_artist.is_empty() && (a.contains(&record_artist) || record_artist.contains(a))
    }) {
        score += 25;
    }

    if !track.album_title.is_empty() && lrclib_norm(&track.album_title) == lrclib_norm(&rec.album_name) {
        score += 20;
    }

    let duration_diff = if rec.duration > 0.0 {
        let diff = (rec.duration - track.duration_ms as f64 / 1000.0).abs() as f32;
        if diff <= 2.0 {
            score += 40;
        } else if diff <= 5.0 {
            score += 25;
        } else if diff <= 10.0 {
            score += 10;
        } else {
            score -= diff.min(60.0) as i32;
        }
        Some(diff)
    } else {
        None
    };

    let synced = rec.synced_lyrics.as_deref().is_some_and(|s| !s.trim().is_empty());
    let plain = rec.plain_lyrics.as_deref().is_some_and(|s| !s.trim().is_empty());
    if synced {
        score += 40; // настоящие таймкоды важнее обычного текста
    } else if plain {
        score += 20;
    } else {
        score -= 200;
    }
    LrclibCandidate { rec: rec.clone(), score, artist, title, duration_diff }
}

fn lrclib_ok(c: &LrclibCandidate) -> bool {
    if c.artist {
        c.score >= 40
    } else {
        // Без совпадения исполнителя берём только точное название и близкую длительность.
        c.title && c.duration_diff.is_some_and(|d| d <= 5.0) && c.score >= 100
    }
}

fn lrclib_best(records: &[LrclibRecord], track: &Track) -> Option<LrclibRecord> {
    let mut seen: Vec<u64> = Vec::new();
    let mut best: Option<LrclibCandidate> = None;
    for rec in records {
        if rec.instrumental || seen.contains(&rec.id) {
            continue;
        }
        seen.push(rec.id);
        let candidate = lrclib_score(rec, track);
        if !lrclib_ok(&candidate) {
            continue;
        }
        if best.as_ref().is_none_or(|b| candidate.score > b.score) {
            best = Some(candidate);
        }
    }
    best.map(|c| c.rec)
}

fn lrclib_records(v: Value) -> Vec<LrclibRecord> {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| serde_json::from_value(x.clone()).ok()).collect())
        .unwrap_or_default()
}

fn lrclib_convert(rec: LrclibRecord) -> Lyrics {
    let mut out = Lyrics::default();
    out.source = "LRCLib".into();
    if let Some(s) = rec.synced_lyrics.as_deref().filter(|s| !s.trim().is_empty()) {
        out.synced = parse_lrc(s);
    }
    if let Some(s) = rec.plain_lyrics.as_deref().filter(|s| !s.trim().is_empty()) {
        out.text = s.lines().map(|l| l.trim_end().to_string()).collect();
    }
    out
}

fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

fn sign(msg: &str) -> Res<String> {
    sign_with(SIGN_KEY, msg)
}

fn sign_with(key: &str, msg: &str) -> Res<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).map_err(|e| e.to_string())?;
    mac.update(msg.as_bytes());
    Ok(base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes()))
}

fn xml_tag<'a>(xml: &'a str, name: &str) -> Res<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open).ok_or(format!("нет <{name}> в download-info"))? + open.len();
    let end = xml[start..].find(&close).ok_or(format!("нет </{name}>"))? + start;
    Ok(&xml[start..end])
}

fn short(s: &str) -> String {
    s.chars().take(200).collect()
}

/// При `X-Yandex-Music-Without-Invocation-Info: 1` сервер отдаёт тело напрямую, без
/// обёртки `{"result": ...}`; с заголовком — в обёртке. Оба вида допустимы.
fn unwrap_result(v: Value) -> Value {
    v.get("result").cloned().unwrap_or(v)
}

/// Проверяет, что `downloadInfo` относится к запрошенному треку.
fn download_info_is_track(di: &Value, track_id: &str) -> bool {
    let got = str_of(di, "trackId");
    got.is_empty() || got == track_id
}

impl Api {
    pub fn new(token: &str) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(120))
            .connect_timeout(Duration::from_secs(10))
            .user_agent("Yandex-Music-API")
            .gzip(true)
            .build()
            .expect("http client");
        Api { http, token: token.trim().to_string() }
    }

    /// Настройки аккаунта: `aiContentReductionEnabled` и прочее.
    pub fn account_settings(&self) -> Res<Value> {
        self.get("/account/settings", &[])
    }

    pub fn set_account_setting(&self, key: &str, value: &str) -> Res<()> {
        self.send(self.req(Method::POST, "/account/settings").form(&[(key, value)])).map(|_| ())
    }

    /// Запрос к API или по адресу из ответа сервера. Токен добавляется, только если адрес
    /// https и на хосте Яндекса: подменённый ответ не уведёт его на чужой сервер.
    fn req(&self, method: Method, path_or_url: &str) -> RequestBuilder {
        self.req_as(method, path_or_url, ANDROID_CLIENT)
    }

    /// Запрос от имени десктопного клиента, с теми же заголовками, что у оригинала.
    /// Заголовок клиента ровно один: reqwest не заменяет заголовок, а добавляет второй.
    fn desktop_req(&self, method: Method, path: &str) -> RequestBuilder {
        self.req_as(method, path, crate::client::desktop_client())
            .header("X-Yandex-Music-Device", crate::client::device_header())
            .header("X-Yandex-Music-Without-Invocation-Info", "1")
    }

    /// Запрос от имени десктопного плеера без device-заголовка.
    fn player_req(&self, method: Method, path: &str) -> RequestBuilder {
        self.req_as(method, path, crate::client::desktop_client())
            .header("X-Yandex-Music-Frontend", "new")
            .header("X-Yandex-Music-Without-Invocation-Info", "1")
    }

    fn req_as(&self, method: Method, path_or_url: &str, client: &str) -> RequestBuilder {
        let url = if path_or_url.starts_with("https://") || path_or_url.starts_with("http://") {
            path_or_url.to_string()
        } else {
            format!("{BASE}{path_or_url}")
        };
        let trusted = reqwest::Url::parse(&url).is_ok_and(|u| token_allowed(&u));
        let mut rb = self
            .http
            .request(method, url)
            .header("X-Yandex-Music-Client", client)
            .header("Accept-Language", lang());
        if trusted && !self.token.is_empty() {
            rb = rb.header("Authorization", format!("OAuth {}", self.token));
        }
        rb
    }

    fn send_text(&self, rb: RequestBuilder) -> Res<(reqwest::StatusCode, String)> {
        let resp = rb.send().map_err(|e| format!("сеть: {}", crate::config::chain(&e)))?;
        let status = resp.status();
        let text = resp.text().map_err(|e| format!("сеть: {}", crate::config::chain(&e)))?;
        Ok((status, text))
    }

    /// Запрос к API: возвращает `result`, а при ответе без invocationInfo — всё тело целиком.
    fn send(&self, rb: RequestBuilder) -> Res<Value> {
        let (status, text) = self.send_text(rb)?;
        let v: Value = serde_json::from_str(&text).map_err(|_| format!("HTTP {status}: {}", short(&text)))?;
        if !status.is_success() {
            let msg = v
                .pointer("/error/message")
                .or_else(|| v.pointer("/error/name"))
                .or_else(|| v.get("message"))
                .or_else(|| v.get("name"))
                .and_then(|m| m.as_str())
                .unwrap_or("");
            if status.as_u16() == 401 || status.as_u16() == 403 {
                return Err(format!("нет доступа (HTTP {status}) — токен не подошёл или истёк. {msg}"));
            }
            return Err(format!("HTTP {status}: {msg}"));
        }
        Ok(unwrap_result(v))
    }

    fn get(&self, path: &str, query: &[(&str, &str)]) -> Res<Value> {
        self.send(self.req(Method::GET, path).query(query))
    }

    pub fn account(&self) -> Res<Account> {
        let v = self.get("/account/status", &[])?;
        let acc = v.get("account").ok_or("в ответе нет account")?;
        let uid = s(acc.get("uid")).ok_or("Яндекс не узнал токен — нужно войти заново")?;
        let has_plus = v.pointer("/plus/hasPlus").and_then(|x| x.as_bool()).unwrap_or(false);
        Ok(Account {
            uid,
            login: str_of(acc, "login"),
            has_plus: plus_unlock() || has_plus,
        })
    }

    /// Имя для показа и ссылка на аватар 100×100.
    pub fn about(&self) -> Res<(String, Option<String>)> {
        let v = self.get("/account/about", &[])?;
        let name = s(v.get("publicName")).filter(|n| !n.is_empty()).unwrap_or_else(|| str_of(&v, "login"));
        let avatar = s(v.get("avatarId")).map(|id| format!("https://avatars.yandex.net/get-yapic/{id}/islands-retina-50"));
        Ok((name, avatar))
    }

    /// Блоки лендингов отвечают так же, как официальному приложению для Windows.
    #[cfg(not(target_os = "android"))]
    pub fn get_raw(&self, path: &str) -> Res<Value> {
        self.send_raw(self.desktop_req(Method::GET, path))
    }

    /// На телефоне блоки как у мобильного клиента: сервер собирает страницы по его версии.
    #[cfg(target_os = "android")]
    pub fn get_raw(&self, path: &str) -> Res<Value> {
        let rb = self
            .req_as(Method::GET, path, crate::client::ANDROID_APP_CLIENT)
            .header("X-Yandex-Music-Device", crate::client::mobile_device_header());
        self.send_raw(rb)
    }

    pub fn post_raw(&self, path: &str, body: &Value) -> Res<Value> {
        self.send_raw(self.desktop_req(Method::POST, path).json(body))
    }

    fn send_raw(&self, rb: RequestBuilder) -> Res<Value> {
        let (status, text) = self.send_text(rb)?;
        if !status.is_success() {
            return Err(format!("HTTP {status}: {}", short(&text)));
        }
        let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        Ok(unwrap_result(v))
    }

    /// Трейлер исполнителя, альбома или плейлиста: заголовок и несколько треков.
    /// `path` — `artists/<id>`, `albums/<id>` или `users/<uid>/playlists/<kind>`.
    pub fn trailer(&self, path: &str) -> Res<(String, Vec<Track>)> {
        let v = self.get_raw(&format!("/{path}/trailer"))?;
        let t = v.get("trailer").unwrap_or(&v);
        let title = t.get("title").and_then(|x| x.as_str()).unwrap_or("Трейлер").to_string();
        let tracks: Vec<Track> = t
            .get("tracks")
            .and_then(|a| a.as_array())
            .map(|a| a.iter().filter_map(parse_track).collect())
            .or_else(|| v.get("track").and_then(parse_track).map(|t| vec![t]))
            .unwrap_or_default();
        if tracks.is_empty() {
            return Err("трейлер недоступен".into());
        }
        Ok((title, tracks))
    }

    /// Обложка «Мне нравится» — это плейлист kind 3.
    pub fn likes_cover(&self, uid: &str) -> Option<String> {
        let v = self.get(&format!("/users/{uid}/playlists/3"), &[]).ok()?;
        v.pointer("/cover/uri").and_then(|u| u.as_str()).map(String::from)
    }

    pub fn collection(&self, uid: &str) -> Res<Collection> {
        let likes = self.get_raw("/landing-blocks/collection/playlist-with-likes?count=8")?;
        let top = self.get_raw("/personal/top/artists/month?count=5").unwrap_or_default();
        let pls = self.get_raw("/landing-blocks/collection/playlists-liked-and-playlists-created?count=8").unwrap_or_default();
        let albums = self.get_raw("/landing-blocks/collection/albums-liked-and-albums-presaved?count=8").unwrap_or_default();
        let likes_cover = self.likes_cover(uid);
        Ok(Collection {
            likes_count: likes.pointer("/summary/count").and_then(|c| c.as_u64()).unwrap_or(0),
            likes_cover,
            likes_preview: likes.get("tracks").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(parse_track).collect()).unwrap_or_default(),
            top_artists: top.get("artists").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(parse_top_artist).collect()).unwrap_or_default(),
            playlist_tabs: tabs(&pls, "playlist", parse_playlist),
            album_tabs: tabs(&albums, "album", parse_album),
        })
    }

    pub fn search_landing(&self) -> Res<SearchLanding> {
        let sug = self.get_raw("/search/suggestions/q2v").unwrap_or_default();
        let chart = self.get_raw("/landing/block/chart").unwrap_or_default();
        Ok(SearchLanding {
            suggestions: sug
                .get("items")
                .and_then(|i| i.as_array())
                .map(|a| a.iter().filter_map(|x| x.get("query")?.as_str().map(String::from)).collect())
                .unwrap_or_default(),
            mixes: cards(&self.get_raw("/landing/block/mixes/mixes_music")?),
            missed: cards(&self.get_raw("/landing/block/editorial/compilation/foreign").unwrap_or_default()),
            new_playlists: cards(&self.get_raw("/landing-blocks/new-playlists").unwrap_or_default()),
            chart: chart
                .pointer("/chart/tracks")
                .and_then(|t| t.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            Some(ChartTrack {
                                track: parse_track(x.get("track")?)?,
                                position: x.pointer("/chart/position").and_then(|p| p.as_u64()).unwrap_or(0) as u32,
                                progress: x.pointer("/chart/progress").and_then(|p| p.as_str()).unwrap_or("same").to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            history: cards(&self.get_raw("/landing-blocks/history").unwrap_or_default()),
        })
    }

    pub fn artist_full(&self, id: &str) -> Res<ArtistFull> {
        let info = self.get_raw(&format!("/artists/{id}/info"))?;
        let a = info.get("artist").and_then(parse_artist).ok_or("нет данных об исполнителе")?;
        let tracks = self.get_raw(&format!("/artists/{id}/tracks")).unwrap_or_default();
        let fam = self.get_raw(&format!("/artists/{id}/familiar-you/info?withWaveInfo=true&withCollectionInfo=true")).unwrap_or_default();
        let block = |b: &str| cards(&self.get_raw(&format!("/artists/{id}/blocks/{b}")).unwrap_or_default());
        // Сервер отдаёт альбомы вперемешку, у оригинала новые идут первыми (#52).
        let by_year = |mut v: Vec<Card>| {
            v.sort_by_key(|c| std::cmp::Reverse(c.year.get(..4).and_then(|y| y.parse::<u32>().ok()).unwrap_or(0)));
            v
        };
        Ok(ArtistFull {
            id: a.id.clone(),
            name: a.name.clone(),
            cover: a.cover.clone(),
            color: a.color,
            listeners: info.pointer("/stats/lastMonthListeners").and_then(|x| x.as_u64()),
            popular: tracks.get("tracks").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(parse_track).take(5).collect()).unwrap_or_default(),
            familiar_tracks: fam.pointer("/collection/trackCount").and_then(|x| x.as_u64()).unwrap_or(0)
                + fam.pointer("/wave/trackCount").and_then(|x| x.as_u64()).unwrap_or(0),
            familiar_albums: fam.pointer("/collection/albumCount").and_then(|x| x.as_u64()).unwrap_or(0),
            studio: by_year(block("artist-studio-albums")),
            albums: by_year(block("artist-albums")),
            playlists: block("artist-playlists"),
            compilations: block("artist-compilations"),
            similar: block("similar-artists"),
            release: self.get_raw(&format!("/artists/{id}/blocks/artist-release")).ok().and_then(|v| release_card(&v)),
        })
    }

    /// Закрепить в боковой панели или открепить: album:ID, artist:ID, playlist:UID:KIND, station:ID.
    pub fn pin(&self, target: &str, pin: bool) -> Res<()> {
        let method = if pin { Method::PUT } else { Method::DELETE };
        let (path, query, body): (&str, Vec<(&str, String)>, Value) = if let Some(st) = target.strip_prefix("station:") {
            ("/pin/wave", vec![("seeds", st.to_string())], json!({ "seeds": [st] }))
        } else {
            match target.split(':').collect::<Vec<_>>().as_slice() {
                ["album", id] => ("/pin/album", vec![("id", id.to_string())], json!({ "id": id })),
                ["artist", id] => ("/pin/artist", vec![("id", id.to_string())], json!({ "id": id })),
                ["playlist", uid, kind] => {
                    ("/pin/playlist", vec![("uid", uid.to_string()), ("kind", kind.to_string())], json!({ "uid": uid, "kind": kind }))
                }
                _ => return Err(format!("нельзя закрепить {target}")),
            }
        };
        let (status, text) = self.send_text(self.desktop_req(method, path).query(&query).json(&body))?;
        if status.is_success() {
            Ok(())
        } else {
            Err(format!("HTTP {status}: {}", short(&text)))
        }
    }

    /// Лайк альбома или исполнителя: `kind` — albums или artists.
    pub fn like_entity(&self, uid: &str, kind: &str, id: &str, remove: bool) -> Res<()> {
        let action = if remove { "remove" } else { "add-multiple" };
        let field = match kind {
            "albums" => "album-ids",
            "playlists" => "playlist-ids",
            _ => "artist-ids",
        };
        self.send(self.req(Method::POST, &format!("/users/{uid}/likes/{kind}/{action}")).form(&[(field, id)]))
            .map(|_| ())
    }

    /// Вкладки «Смотреть всё» коллекции: block — playlists-liked-and-playlists-created или albums-liked-and-albums-presaved.
    pub fn collection_tabs(&self, block: &str) -> Res<Vec<(String, Vec<Card>)>> {
        let v = self.get_raw(&format!("/landing-blocks/collection/{block}?count=500"))?;
        Ok(if block.starts_with("albums") {
            tabs(&v, "album", parse_album).into_iter().map(|(t, a)| (t, a.iter().map(album_card).collect())).collect()
        } else {
            tabs(&v, "playlist", parse_playlist).into_iter().map(|(t, p)| (t, p.iter().map(playlist_card).collect())).collect()
        })
    }

    /// Все альбомы исполнителя: path — direct-albums или also-albums, sort — year или rating.
    pub fn artist_albums(&self, id: &str, path: &str, sort: &str) -> Res<Vec<Card>> {
        let v = self.get_raw(&format!("/artists/{id}/{path}?page=0&page-size=200&sort-by={sort}"))?;
        Ok(v.get("albums").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(parse_album).map(|a| album_card(&a)).collect()).unwrap_or_default())
    }

    pub fn similar_artists(&self, id: &str) -> Res<Vec<Card>> {
        let v = self.get_raw(&format!("/artists/{id}/similar"))?;
        Ok(v.get("similarArtists")
            .and_then(|a| a.as_array())
            .map(|a| a.iter().filter_map(parse_artist).map(|a| artist_card(&a)).collect())
            .unwrap_or_default())
    }

    /// Понравившиеся исполнители, как на странице «Исполнители» коллекции.
    pub fn liked_artists(&self, uid: &str) -> Res<Vec<Artist>> {
        let mut out = Vec::new();
        for page in 0..10 {
            let v = self.get_raw(&format!("/users/{uid}/likes/artists/page?page={page}&pageSize=100"))?;
            let batch: Vec<Artist> = v.get("artists").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(parse_artist).collect()).unwrap_or_default();
            let n = batch.len();
            out.extend(batch);
            if n < 100 {
                break;
            }
        }
        Ok(out)
    }

    /// Понравившиеся плейлисты как цели: playlist:UID:KIND.
    pub fn liked_playlist_keys(&self, uid: &str) -> Res<Vec<String>> {
        let v = self.get(&format!("/users/{uid}/likes/playlists"), &[])?;
        Ok(v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        let p = x.get("playlist")?;
                        Some(format!("playlist:{}:{}", s(p.get("uid")).or_else(|| s(p.pointer("/owner/uid")))?, s(p.get("kind"))?))
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    pub fn liked_album_ids(&self, uid: &str) -> Res<Vec<String>> {
        let v = self.get(&format!("/users/{uid}/likes/albums"), &[])?;
        Ok(v.as_array().map(|a| a.iter().filter_map(|x| s(x.get("id"))).collect()).unwrap_or_default())
    }

    pub fn wheel(&self) -> Res<Vec<WheelItem>> {
        let (status, text) = self.send_text(self.desktop_req(Method::POST, "/wheel/new").json(&json!({})))?;
        if !status.is_success() {
            return Err(format!("HTTP {status}: {}", short(&text)));
        }
        let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let v = v.get("result").cloned().unwrap_or(v);
        Ok(v.get("items")
            .and_then(|i| i.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|it| {
                        let d = it.get("data")?;
                        Some(WheelItem {
                            name: d.pointer("/wave/name")?.as_str()?.to_string(),
                            description: str_of(it, "description"),
                            cover: d.pointer("/agent/cover/uri").and_then(|u| u.as_str()).map(String::from),
                            round: d.pointer("/agent/entity/type").and_then(|t| t.as_str()) == Some("artist"),
                            color: hex_color(d.pointer("/agent/cover/color")),
                            seeds: d
                                .pointer("/wave/seeds")
                                .and_then(|s| s.as_array())
                                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                                .unwrap_or_default(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Похожие треки, как в блоке под плеером телефона.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn similar_tracks(&self, track_id: &str) -> Res<Vec<Track>> {
        let v = self.get(&format!("/tracks/{track_id}/similar"), &[])?;
        Ok(v.get("similarTracks").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(parse_track).collect()).unwrap_or_default())
    }

    /// Исполнитель и сколько человек слушали его за месяц.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn artist_brief(&self, id: &str) -> Res<(Artist, Option<u64>)> {
        let info = self.get_raw(&format!("/artists/{id}/brief-info"))?;
        let a = info.get("artist").and_then(parse_artist).ok_or("нет данных об исполнителе")?;
        Ok((a, info.pointer("/stats/lastMonthListeners").and_then(|x| x.as_u64())))
    }

    pub fn pins(&self) -> Res<Vec<Pin>> {
        let v = self.get("/pins", &[])?;
        Ok(v.get("pins").and_then(|p| p.as_array()).map(|a| a.iter().filter_map(parse_pin).collect()).unwrap_or_default())
    }

    pub fn tracks(&self, ids: &[String]) -> Res<Vec<Track>> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(250) {
            let v = self.send(self.req(Method::POST, "/tracks").form(&[("track-ids", chunk.join(","))]))?;
            if let Some(a) = v.as_array() {
                out.extend(a.iter().filter_map(parse_track));
            }
        }
        Ok(out)
    }

    // ---------- волна ----------

    fn session_req(&self, path: &str, body: &Value) -> Res<Value> {
        let mut rb = self.desktop_req(Method::POST, path).json(body);
        if LESS_AI.load(std::sync::atomic::Ordering::Relaxed) {
            rb = rb.header("X-Yandex-Music-AI-Content-Rate", "reduced");
        }
        self.send_raw(rb)
    }

    /// Треки волны через сессию ротора, как у оригинала.
    ///
    /// `Session::Next` — следующий пакет: в `queue` уходят трек, на котором сменился трек, и
    /// тот, что заиграл после него, а с ними отложенные фидбеки (пропуск, дослушал), чтобы
    /// сервер подбирал треки уже с их учётом. `Session::Clone` — продолжение волны после
    /// перезапуска: сервер заводит новую сессию с историей старой. Если сессия истекла или
    /// её нет, начинается новая.
    pub fn wave_session(&self, station: &str, session: WaveSession, queue: &[String], feedbacks: &[Value]) -> Res<Batch> {
        match session {
            WaveSession::Next(id) => {
                let mut body = json!({ "queue": queue });
                if !feedbacks.is_empty() {
                    body["feedbacks"] = json!(feedbacks);
                }
                match self.session_req(&format!("/rotor/session/{id}/tracks"), &body) {
                    Ok(v) => return parse_batch(&v, id.to_string()),
                    Err(e) => crate::config::log(format!("сессия {id}: {e}, начинаем новую")),
                }
            }
            WaveSession::Clone(id) => {
                let mut body = json!({
                    "queue": queue,
                    "includeTracksInResponse": true,
                    "includeWaveModel": true,
                    "interactive": false,
                });
                if !allow_explicit() {
                    body["allowExplicit"] = json!(false);
                }
                match self.session_req(&format!("/rotor/session/{id}/clone"), &body) {
                    Ok(v) => {
                        let id = str_of(&v, "radioSessionId");
                        return parse_batch(&v, id);
                    }
                    Err(e) => crate::config::log(format!("сессия {id}: {e}, начинаем новую")),
                }
            }
            WaveSession::New => {}
        }
        let mut seeds = vec![station.to_string()];
        if station == WAVE {
            seeds.extend(self.wave_settings());
        }
        let mut body = json!({
            "seeds": seeds,
            "includeTracksInResponse": true,
            "includeWaveModel": true,
            "interactive": true,
        });
        if !allow_explicit() {
            body["allowExplicit"] = json!(false);
        }
        let v = self.session_req("/rotor/session/new", &body)?;
        let id = str_of(&v, "radioSessionId");
        parse_batch(&v, id)
    }

    /// История прослушиваний: оригинал шлёт её при каждой смене трека. Без неё сервер не знает,
    /// что звучало, и рекомендации (волна в том числе) не подстраиваются под вкус.
    pub fn plays(&self, uid: &str, play: &Value) -> Res<()> {
        let now = iso_now();
        let rb = self
            .desktop_req(Method::POST, "/plays")
            .header("X-Yandex-Music-Multi-Auth-User-Id", uid)
            .query(&[("clientNow", now.as_str())])
            .json(&json!({ "plays": [play] }));
        let (status, text) = self.send_text(rb)?;
        if status.is_success() {
            Ok(())
        } else {
            Err(format!("HTTP {status}: {}", short(&text)))
        }
    }

    /// Настройки «Моей волны» («По характеру», «Под настроение», «По языку»), выбранные в любом
    /// клиенте: seeds `setting…` последней волны, если это была «Моя волна».
    fn wave_settings(&self) -> Vec<String> {
        let v = match self.get("/rotor/wave/last", &[]) {
            Ok(v) => v,
            Err(e) => {
                crate::config::log(format!("rotor/wave/last: {e}"));
                return Vec::new();
            }
        };
        let seeds: Vec<&str> = v
            .get("seeds")
            .and_then(|s| s.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        let (settings, rest): (Vec<&str>, Vec<&str>) = seeds.into_iter().partition(|s| s.starts_with("setting"));
        if rest == [WAVE] {
            settings.into_iter().map(String::from).collect()
        } else {
            Vec::new()
        }
    }

    /// Отправить фидбек сессии (тело из [`session_event`]).
    pub fn session_feedback(&self, session: &str, body: &Value) -> Res<()> {
        self.session_req(&format!("/rotor/session/{session}/feedback/"), body).map(|_| ())
    }

    /// Фидбек станции: radioStarted / trackStarted / trackFinished / skip.
    pub fn feedback(&self, station: &str, kind: &str, track: Option<&str>, played: Option<f64>, batch_id: &str, from: &str) -> Res<()> {
        let mut body = json!({ "type": kind, "timestamp": now().as_secs_f64() });
        if kind == "radioStarted" {
            body["from"] = json!(from);
        }
        if let Some(t) = track {
            body["trackId"] = json!(t);
        }
        if let Some(p) = played {
            body["totalPlayedSeconds"] = json!(p);
        }
        let mut rb = self.req(Method::POST, &format!("/rotor/station/{station}/feedback")).json(&body);
        if !batch_id.is_empty() {
            rb = rb.query(&[("batch-id", batch_id)]);
        }
        self.send(rb).map(|_| ())
    }

    // ---------- лайки ----------

    pub fn liked_ids(&self, uid: &str) -> Res<Vec<String>> {
        let v = self.get(&format!("/users/{uid}/likes/tracks"), &[])?;
        Ok(v.pointer("/library/tracks")
            .and_then(|t| t.as_array())
            .map(|a| a.iter().filter_map(|x| s(x.get("id"))).collect())
            .unwrap_or_default())
    }

    pub fn liked_tracks(&self, uid: &str) -> Res<Vec<Track>> {
        let ids = self.liked_ids(uid)?;
        let mut tracks = self.tracks(&ids)?;
        let pos: std::collections::HashMap<&str, usize> = ids.iter().enumerate().map(|(i, id)| (id.as_str(), i)).collect();
        tracks.sort_by_key(|t| pos.get(t.id.as_str()).copied().unwrap_or(usize::MAX));
        Ok(tracks)
    }

    pub fn like(&self, uid: &str, track_full_id: &str, remove: bool) -> Res<()> {
        let action = if remove { "remove" } else { "add-multiple" };
        self.send(self.req(Method::POST, &format!("/users/{uid}/likes/tracks/{action}")).form(&[("track-ids", track_full_id)]))
            .map(|_| ())
    }

    pub fn dislike(&self, uid: &str, track_full_id: &str) -> Res<()> {
        self.send(
            self.req(Method::POST, &format!("/users/{uid}/dislikes/tracks/add-multiple"))
                .form(&[("track-ids", track_full_id)]),
        )
        .map(|v| crate::config::log(format!("dislike {track_full_id}: {v}")))
    }

    // ---------- каталог ----------

    pub fn search(&self, text: &str, kind: &str) -> Res<Search> {
        let v = self.get("/search", &[("text", text), ("type", kind), ("page", "0"), ("nocorrect", "false")])?;
        Ok(Search {
            tracks: results(&v, "tracks", parse_track),
            artists: results(&v, "artists", parse_artist),
            albums: results(&v, "albums", parse_album),
            playlists: results(&v, "playlists", parse_playlist),
        })
    }

    /// «Знакомое вам» у исполнителя: сначала треки из коллекции, потом слышанные в Моей волне.
    pub fn artist_familiar(&self, id: &str) -> Res<Vec<Track>> {
        let v = self.get_raw(&format!("/artists/{id}/familiar-you?waveTracksLimit=100&collectionTracksLimit=100&collectionAlbumsLimit=20"))?;
        let mut seen = std::collections::HashSet::new();
        let tracks = ["/collection/tracks", "/wave/tracks"]
            .iter()
            .filter_map(|p| v.pointer(p).and_then(|t| t.as_array()))
            .flatten()
            .filter_map(|x| parse_track(x.get("track").unwrap_or(x)))
            .filter(|t| seen.insert(t.id.clone()))
            .collect();
        Ok(tracks)
    }

    pub fn artist_tracks(&self, id: &str) -> Res<Vec<Track>> {
        let mut out = Vec::new();
        for page in 0..10 {
            let p = page.to_string();
            let v = self.get(&format!("/artists/{id}/tracks"), &[("page", &p), ("page-size", "100")])?;
            let got: Vec<Track> = v.get("tracks").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(parse_track).collect()).unwrap_or_default();
            let total = v.pointer("/pager/total").and_then(|t| t.as_u64()).unwrap_or(0) as usize;
            let empty = got.is_empty();
            out.extend(got);
            if empty || out.len() >= total {
                break;
            }
        }
        Ok(out)
    }

    pub fn album(&self, id: &str) -> Res<(Album, Vec<Track>)> {
        let v = self.get(&format!("/albums/{id}/with-tracks"), &[])?;
        let album = parse_album(&v).ok_or("нет данных об альбоме")?;
        let tracks = v
            .get("volumes")
            .and_then(|x| x.as_array())
            .map(|vols| vols.iter().filter_map(|d| d.as_array()).flatten().filter_map(parse_track).collect())
            .unwrap_or_default();
        Ok((album, tracks))
    }

    pub fn playlist(&self, uid: &str, kind: &str) -> Res<(Playlist, Vec<Track>)> {
        let v = self.get(&format!("/users/{uid}/playlists/{kind}"), &[])?;
        let pl = parse_playlist(&v).ok_or("нет данных о плейлисте")?;
        let items = v.get("tracks").and_then(|t| t.as_array()).cloned().unwrap_or_default();
        let revision = v.get("revision").and_then(Value::as_u64);
        let mut tracks: Vec<Track> = items.iter().enumerate().filter_map(|(index, i)| Some(playlist_entry_track(i, parse_track(i.get("track")?)?, revision, index))).collect();
        if tracks.is_empty() && !items.is_empty() {
            let ids: Vec<String> = items.iter().filter_map(|i| s(i.get("id"))).collect();
            let found: std::collections::HashMap<_, _> = self.tracks(&ids)?.into_iter().map(|t| (t.id.clone(), t)).collect();
            tracks = items.iter().enumerate().filter_map(|(index, item)| {
                let track = found.get(&s(item.get("id"))?)?;
                Some(playlist_entry_track(item, track.clone(), revision, index))
            }).collect();
        }
        Ok((pl, tracks))
    }

    /// Полные id треков плейлиста по публичной ссылке `/playlists/<id>` — для переноса лайков
    /// из мода. `richTracks=false` ответ дешевле: нужен только `id` и `albumId`.
    pub fn playlist_track_ids(&self, id: &str) -> Res<Vec<String>> {
        let v = self.get(&format!("/playlist/{id}"), &[("richTracks", "false")])?;
        Ok(v.get("tracks")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let track = s(item.get("id"))?;
                        Some(match s(item.get("albumId")) {
                            Some(album) => format!("{track}:{album}"),
                            None => track,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    pub fn playlists(&self, uid: &str) -> Res<Vec<Playlist>> {
        let v = self.get(&format!("/users/{uid}/playlists/list"), &[])?;
        Ok(v.as_array().map(|a| a.iter().filter_map(parse_playlist).collect()).unwrap_or_default())
    }

    pub fn create_playlist(&self, uid: &str, title: &str) -> Res<Playlist> {
        let v = self.send(
            self.req(Method::POST, &format!("/users/{uid}/playlists/create"))
                .form(&[("title", title), ("visibility", "private")]),
        )?;
        parse_playlist(&v).ok_or_else(|| "Яндекс не вернул новый плейлист".into())
    }

    /// Добавляет треки в начало плейлиста или в конец (`ADD_TO_END`) одним запросом.
    /// Ревизию берём свежую, иначе API отвечает 412.
    pub fn add_to_playlist(&self, uid: &str, kind: &str, tracks: &[Track]) -> Res<()> {
        let v = self.get(&format!("/users/{uid}/playlists/{kind}"), &[])?;
        let revision = v.get("revision").and_then(|r| r.as_u64()).unwrap_or(1).to_string();
        let items: Vec<_> = tracks
            .iter()
            .map(|t| {
                let mut item = json!({ "id": t.id });
                if let Some(a) = &t.album_id {
                    item["albumId"] = json!(a);
                }
                item
            })
            .collect();
        let at = if ADD_TO_END.load(std::sync::atomic::Ordering::Relaxed) {
            v.get("trackCount").and_then(|n| n.as_u64()).unwrap_or(0)
        } else {
            0
        };
        let diff = json!([{ "op": "insert", "at": at, "tracks": items }]).to_string();
        self.send(
            self.req(Method::POST, &format!("/users/{uid}/playlists/{kind}/change-relative"))
                .form(&[("kind", kind), ("revision", revision.as_str()), ("diff", diff.as_str())]),
        )
        .map(|_| ())
    }

    /// Индекс и ревизия должны относиться к одному снимку плейлиста.
    pub fn remove_from_playlist(&self, uid: &str, kind: &str, t: &Track) -> Res<()> {
        let v = self.get(&format!("/users/{uid}/playlists/{kind}"), &[])?;
        let revision = v.get("revision").and_then(Value::as_u64).ok_or("нет ревизии плейлиста")?.to_string();
        let at = playlist_remove_index(&v, t)?;
        let mut item = json!({ "id": t.id });
        if let Some(a) = t.playlist_slot.as_ref().and_then(|slot| slot.album.as_ref()).or(t.album_id.as_ref()) {
            item["albumId"] = json!(a);
        }
        let diff = json!([{ "op": "delete", "from": at, "to": at + 1, "tracks": [item] }]).to_string();
        self.send(
            self.req(Method::POST, &format!("/users/{uid}/playlists/{kind}/change-relative"))
                .form(&[("kind", kind), ("revision", revision.as_str()), ("diff", diff.as_str())]),
        )
        .map(|_| ())
    }

    /// Название (`name`) или описание (`description`) плейлиста.
    pub fn set_playlist_field(&self, uid: &str, kind: &str, field: &str, value: &str) -> Res<()> {
        self.send(self.req(Method::POST, &format!("/users/{uid}/playlists/{kind}/{field}")).query(&[("value", value)])).map(|_| ())
    }

    pub fn delete_playlist(&self, uid: &str, kind: &str) -> Res<()> {
        self.send(self.req(Method::POST, &format!("/users/{uid}/playlists/{kind}/delete"))).map(|_| ())
    }

    /// Загружает обложку (поле формы `image`, как у оригинала), возвращает адрес новой.
    pub fn upload_playlist_cover(&self, uid: &str, kind: &str, file: &str, bytes: Vec<u8>) -> Res<String> {
        let boundary = format!("----yml{:x}", now().as_nanos());
        let mime = if file.to_lowercase().ends_with(".png") { "image/png" } else { "image/jpeg" };
        let name = file.rsplit(['\\', '/']).next().unwrap_or("cover.jpg").replace('"', "");
        let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n").into_bytes();
        body.extend(bytes);
        body.extend(format!("\r\n--{boundary}--\r\n").into_bytes());
        let v = self.send(
            self.req(Method::POST, &format!("/users/{uid}/playlists/{kind}/cover/upload"))
                .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
                .body(body),
        )?;
        Ok(v.pointer("/cover/uri").and_then(|u| u.as_str()).unwrap_or("").to_string())
    }

    /// Сначала текст Яндекса (работает у подписчиков), потом LRCLib. Важно именно не
    /// подделывать таймкоды: «Текстомузыка» живёт реальными метками строк, по ним же
    /// клик перематывает трек. Обычный текст без меток остаётся обычным текстом.
    pub fn lyrics(&self, track_id: &str) -> Res<Lyrics> {
        for format in ["LRC", "TEXT"] {
            match self.yandex_lyrics(track_id, format) {
                Ok(l) if format == "LRC" && !l.synced.is_empty() => return Ok(l),
                Ok(l) if format == "TEXT" && !l.text.is_empty() => return Ok(l),
                Ok(_) => {}
                // У трека просто нет текста в Яндексе — это не ошибка, идём в fallback.
                Err(e) if e.starts_with("HTTP 404") => {}
                Err(e) => crate::config::log(format!("текст {track_id} ({format}): {e}")),
            }
        }
        if lrclib_lyrics() {
            if let Some(l) = self.lrclib_lyrics(track_id) {
                return Ok(l);
            }
        }
        Ok(Lyrics::default())
    }

    fn yandex_lyrics(&self, track_id: &str, format: &str) -> Res<Lyrics> {
        let mut out = Lyrics::default();
        let ts = now().as_secs().to_string();
        let sg = sign(&format!("{track_id}{ts}"))?;
        let v = self.get(
            &format!("/tracks/{track_id}/lyrics"),
            &[("format", format), ("timeStamp", &ts), ("sign", &sg)],
        )?;
        let url = v.get("downloadUrl").and_then(|u| u.as_str()).ok_or("нет ссылки на текст")?;
        let (status, text) = self.send_text(self.http.get(url))?;
        if !status.is_success() {
            return Err(format!("текст: HTTP {status}"));
        }
        if yandex_paywall(&text) {
            return Ok(Lyrics::default());
        }
        out.writers = v
            .get("writers")
            .and_then(|w| w.as_array())
            .map(|w| w.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", "))
            .unwrap_or_default();
        out.source = v.pointer("/major/prettyName").and_then(|m| m.as_str()).unwrap_or("").to_string();
        if format == "LRC" {
            out.synced = parse_lrc(&text);
        } else {
            out.text = text.lines().map(|l| l.trim_end().to_string()).collect();
        }
        Ok(out)
    }

    fn lrclib_fetch(&self, path: &str, params: &[(String, String)]) -> Option<Value> {
        let mut url = reqwest::Url::parse(&format!("https://lrclib.net/api/{path}")).ok()?;
        {
            let mut query = url.query_pairs_mut();
            for (key, value) in params {
                query.append_pair(key, value);
            }
        }
        let (status, text) = self
            .send_text(
                self.http
                    .get(url)
                    .timeout(Duration::from_secs(5))
                    .header("Lrclib-Client", "yamusic-rs"),
            )
            .ok()?;
        if !status.is_success() {
            return None;
        }
        serde_json::from_str(&text).ok()
    }

    fn lrclib_lyrics(&self, track_id: &str) -> Option<Lyrics> {
        let track = self.tracks(&[track_id.to_string()]).ok()?.into_iter().next()?;
        let artist = track.artist_list.first().map(|a| a.name.as_str()).unwrap_or("");
        if track.title.is_empty() || artist.is_empty() || track.duration_ms == 0 {
            return None;
        }
        let duration = ((track.duration_ms as f64 / 1000.0).round() as u64).to_string();
        let mut records: Vec<LrclibRecord> = Vec::new();

        // 1. Точный запрос: название, исполнитель, альбом и длительность.
        let mut exact: Vec<(String, String)> = vec![
            ("track_name".into(), track.title.clone()),
            ("artist_name".into(), artist.to_string()),
            ("duration".into(), duration.clone()),
        ];
        if !track.album_title.is_empty() {
            exact.push(("album_name".into(), track.album_title.clone()));
        }
        if let Some(v) = self.lrclib_fetch("get", &exact) {
            if let Ok(r) = serde_json::from_value(v) {
                records.push(r);
            }
        }
        if let Some(r) = lrclib_best(&records, &track) {
            return Some(lrclib_convert(r));
        }

        // 2. Поиск по исполнителю и названию.
        let mut search: Vec<(String, String)> = vec![
            ("track_name".into(), track.title.clone()),
            ("artist_name".into(), artist.to_string()),
        ];
        if let Some(v) = self.lrclib_fetch("search", &search) {
            records.extend(lrclib_records(v));
        }
        if let Some(r) = lrclib_best(&records, &track) {
            return Some(lrclib_convert(r));
        }

        // 3. Только по названию: у LRCLib исполнители часто записаны иначе.
        search.truncate(1);
        if let Some(v) = self.lrclib_fetch("search", &search) {
            records.extend(lrclib_records(v));
        }
        lrclib_best(&records, &track).map(lrclib_convert)
    }

    // ---------- аудио ----------

    /// Прямая ссылка на аудио. Обычным вызовам нужен только URL; те, кто качает байты,
    /// должны использовать [`Api::stream_info`], чтобы не потерять ключ расшифровки.
    pub fn stream_url(&self, track_id: &str) -> Res<String> {
        self.stream_info(track_id).map(|i| i.url)
    }

    /// Ссылка на аудио: сначала десктопный `get-file-info`, затем запасные методы.
    /// Проверяем, что `downloadInfo` относится к запрошенному треку.
    pub fn stream_info(&self, track_id: &str) -> Res<StreamInfo> {
        let mut errors = Vec::new();
        if plus_unlock() {
            match self.file_info_player(track_id, "nq", DESKTOP_CODECS) {
                Ok(info) => return Ok(info),
                Err(e) => {
                    crate::config::log(format!("get-file-info {track_id}: {e}; пробуем обычные методы"));
                    errors.push(e);
                }
            }
            match self.file_info(track_id, "nq", "mp3,aac,he-aac") {
                Ok((codec, url)) => return Ok(StreamInfo { url, key: None, codec }),
                Err(e) => errors.push(format!("get-file-info (обычный): {e}")),
            }
        }
        match self.stream_url_legacy(track_id) {
            Ok(u) => Ok(StreamInfo::plain(u)),
            Err(e) => {
                errors.push(format!("download-info: {e}"));
                Err(errors.join("; "))
            }
        }
    }

    /// Lossless без шифрования есть только как FLAC в MP4. None — у трека нет FLAC.
    pub fn flac_url(&self, track_id: &str) -> Res<Option<String>> {
        self.flac_stream(track_id).map(|i| i.map(|i| i.url))
    }

    pub fn flac_stream(&self, track_id: &str) -> Res<Option<StreamInfo>> {
        if plus_unlock() {
            match self.file_info_player(track_id, "lossless", DESKTOP_CODECS) {
                Ok(info) if info.codec.starts_with("flac") => return Ok(Some(info)),
                Ok(_) => {}
                Err(e) => crate::config::log(format!("get-file-info flac {track_id}: {e}; пробуем старый метод")),
            }
        }
        let (codec, url) = self.file_info(track_id, "lossless", "flac-mp4,flac")?;
        Ok(codec.starts_with("flac").then(|| StreamInfo { url, key: None, codec }))
    }

    fn stream_url_legacy(&self, track_id: &str) -> Res<String> {
        let v = self.get(&format!("/tracks/{track_id}/download-info"), &[])?;
        let arr = v.as_array().ok_or("пустой download-info")?;
        let key = |x: &&Value| {
            (
                !x.get("preview").and_then(|p| p.as_bool()).unwrap_or(false),
                x.get("bitrateInKbps").and_then(|b| b.as_u64()).unwrap_or(0),
            )
        };
let mp3 = || arr.iter().filter(|x| x.get("codec").and_then(|c| c.as_str()) == Some("mp3"));
        let full = |x: &&Value| !x.get("preview").and_then(|p| p.as_bool()).unwrap_or(false);
        let bitrate = |x: &&Value| x.get("bitrateInKbps").and_then(|b| b.as_u64()).unwrap_or(0);
        let pick = match QUALITY.load(std::sync::atomic::Ordering::Relaxed) {
            2 => mp3().filter(full).min_by_key(bitrate),
            1 => mp3().filter(full).filter(|x| bitrate(x) <= 192).max_by_key(bitrate),
            _ => None,
        }
        .or_else(|| mp3().max_by_key(key))
        .or_else(|| arr.iter().max_by_key(key))
        .ok_or("нет вариантов загрузки")?;
        let info_url = pick.get("downloadInfoUrl").and_then(|u| u.as_str()).ok_or("нет downloadInfoUrl")?;
        if !reqwest::Url::parse(info_url).is_ok_and(|u| token_allowed(&u)) {
            return Err("download-info: адрес не на сервере Яндекса".into());
        }
        let (status, xml) = self.send_text(self.req(Method::GET, info_url))?;
        if !status.is_success() {
            return Err(format!("download-info HTTP {status}"));
        }
        let host = xml_tag(&xml, "host")?;
        let path = xml_tag(&xml, "path")?;
        let ts = xml_tag(&xml, "ts")?;
        let sg = xml_tag(&xml, "s")?;
        let digest = Md5::digest(format!("{MP3_SALT}{}{sg}", path.get(1..).unwrap_or("")).as_bytes());
        let hash: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        Ok(format!("https://{host}/get-mp3/{hash}/{ts}{path}"))
    }

    /// Десктопный `get-file-info`: подпись ключом плеера и повтор до совпадения `downloadInfo.trackId`.
    fn file_info_player(&self, track_id: &str, quality: &str, codecs: &str) -> Res<StreamInfo> {
        let ts = now().as_secs().to_string();
        let transports = "encraw";
        let mut sg = sign_with(DESKTOP_SIGN_KEY, &format!("{ts}{track_id}{quality}{codecs}{transports}").replace(',', ""))?;
        sg.pop();
        let mut last = String::new();
        for attempt in 0..10 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(150));
            }
            let rb = self.player_req(Method::GET, "/get-file-info").query(&[
                ("ts", ts.as_str()),
                ("trackId", track_id),
                ("quality", quality),
                ("codecs", codecs),
                ("transports", transports),
                ("sign", sg.as_str()),
            ]);
            let v = self.send(rb)?;
            let di = v.get("downloadInfo").ok_or("нет downloadInfo")?;
            if !download_info_is_track(di, track_id) {
                last = format!("сервер вернул трек {} вместо {track_id}", str_of(di, "trackId"));
                crate::config::log(format!("get-file-info: {last}, попытка {}", attempt + 1));
                continue;
            }
            let url = di
                .get("url")
                .and_then(|u| u.as_str())
                .or_else(|| di.get("urls")?.get(0)?.as_str())
                .ok_or("нет url в downloadInfo")?;
            return Ok(StreamInfo {
                url: url.to_string(),
                key: s(di.get("key")),
                codec: str_of(di, "codec"),
            });
        }
        Err(format!("не удалось получить ссылку на трек: {last}"))
    }

    /// Кодек и ссылка из get-file-info; повторяем запрос, если `trackId` не совпал.
    fn file_info(&self, track_id: &str, quality: &str, codecs: &str) -> Res<(String, String)> {
        let ts = now().as_secs().to_string();
        let transports = "raw";
        let mut sg = sign(&format!("{ts}{track_id}{quality}{codecs}{transports}").replace(',', ""))?;
        sg.pop();
        let mut last = String::new();
        for attempt in 0..5 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(150));
            }
            let v = self.get(
                "/get-file-info",
                &[
                    ("ts", ts.as_str()),
                    ("trackId", track_id),
                    ("quality", quality),
                    ("codecs", codecs),
                    ("transports", transports),
                    ("sign", sg.as_str()),
                ],
            )?;
            let di = v.get("downloadInfo").ok_or("нет downloadInfo")?;
            if !download_info_is_track(di, track_id) {
                last = format!("сервер вернул трек {} вместо {track_id}", str_of(di, "trackId"));
                continue;
            }
            let url = di
                .get("url")
                .and_then(|u| u.as_str())
                .or_else(|| di.get("urls")?.get(0)?.as_str())
                .ok_or("нет url в downloadInfo")?;
            return Ok((str_of(di, "codec"), url.to_string()));
        }
        Err(format!("не удалось получить ссылку на трек: {last}"))
    }

    /// Обычная ссылка без ключа — обёртка для старых вызовов.
    pub fn download_to(&self, url: &str, path: &std::path::Path) -> Res<u64> {
        self.download_stream(&StreamInfo::plain(url.to_string()), path)
    }

    /// Скачать файл потоком на диск, расшифровав его при наличии ключа.
    pub fn download_stream(&self, info: &StreamInfo, path: &std::path::Path) -> Res<u64> {
        use std::io::{Read as _, Write as _};
        let key = crate::crypt::aes_key(info.key.as_deref())?;
        let mut ctr = match key {
            Some(k) => Some(crate::crypt::Ctr128::new(&k)?),
            None => None,
        };
        let mut resp = self.http.get(&info.url).send().map_err(|e| format!("сеть: {}", crate::config::chain(&e)))?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        let expected = resp.content_length();
        let mut f = std::fs::File::create(path).map_err(|e| format!("файл: {e}"))?;
        let mut chunk = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let n = resp.read(&mut chunk).map_err(|e| format!("загрузка прервалась: {e}"))?;
            if n == 0 {
                break;
            }
            if let Some(c) = &mut ctr {
                c.apply(&mut chunk[..n]);
            }
            f.write_all(&chunk[..n]).map_err(|e| format!("файл: {e}"))?;
            total += n as u64;
        }
        f.sync_all().map_err(|e| format!("файл: {e}"))?;
        if expected.is_some_and(|e| e != total) {
            return Err(format!("загрузка оборвалась: {total} из {} байт", expected.unwrap_or(0)));
        }
        Ok(total)
    }

    /// Скачать файл целиком (аудио, обложка). Ссылки уже подписаны — без токена.
    /// Ответ без чтения тела: трек дальше качается по кусочкам.
    pub fn open(&self, url: &str) -> Res<reqwest::blocking::Response> {
        let resp = self.http.get(url).send().map_err(|e| format!("сеть: {}", crate::config::chain(&e)))?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        Ok(resp)
    }

    pub fn fetch_bytes(&self, url: &str) -> Res<Vec<u8>> {
        let resp = self.http.get(url).send().map_err(|e| format!("сеть: {}", crate::config::chain(&e)))?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        resp.bytes().map(|b| b.to_vec()).map_err(|e| format!("сеть: {}", crate::config::chain(&e)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc() {
        let l = parse_lrc("[00:04.64] Uh, check\n[00:05.99] \n[01:15.26] Are you listening?\n[01:20.00]");
        assert_eq!(l.len(), 3);
        assert!((l[2].from - 75.26).abs() < 0.01);
        assert_eq!(l[2].to, Some(80.0));
        assert_eq!(l[0].to, Some(5.99));
        assert_eq!(l[1].text, "");
    }

    #[test]
    fn lrc_cleans_word_tags_and_hours() {
        let l = parse_lrc("\u{feff}[ar:Someone]\n[00:12.34]При<00:12.50>вет\n[01:02:03.45]Конец\n");
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].text, "Привет");
        assert!((l[0].from - 12.34).abs() < 0.01);
        assert!((l[1].from - 3723.45).abs() < 0.01);
    }

    #[test]
    fn lrclib_names_are_folded() {
        assert_eq!(lrclib_norm("Глюк'oZa — Éclair"), "глюк oza eclair");
    }

    #[test]
    fn yandex_paywall_is_not_lyrics() {
        let promo = "[00:01.00] Подключите подписку на Плюс, чтобы видеть тексты песен  \n[59:59.59] ";
        assert!(yandex_paywall(promo));
        assert!(!yandex_paywall("[00:12.34] Привет\n[00:15.00] Мир"));
    }

    #[test]
    #[ignore = "network"]
    fn lyrics_live_with_token() {
        let token = std::env::var("YAMUSIC_TEST_TOKEN").unwrap_or_default();
        let api = Api::new(&token);
        let l = api.lyrics("61693501").unwrap();
        println!("synced={} text={} source={}", l.synced.len(), l.text.len(), l.source);
        assert_eq!(l.source, "LRCLib");
    }

    #[test]
    fn unwrap_result_handles_invocationless_responses() {
        let plain = json!({"downloadInfo": {"trackId": "32957579", "url": "https://..."}});
        assert_eq!(unwrap_result(plain.clone()), plain);
        let wrapped = json!({"invocationInfo": {}, "result": plain.clone()});
        assert_eq!(unwrap_result(wrapped), plain);
        let arr = json!([{"codec": "mp3"}]);
        assert_eq!(unwrap_result(arr.clone()), arr);
    }

    #[test]
    fn download_info_checks_track_id() {
        let ok = json!({"trackId": "32957579", "url": "https://..."});
        assert!(download_info_is_track(&ok, "32957579"));
        let other = json!({"trackId": "66666666", "url": "https://..."});
        assert!(!download_info_is_track(&other, "32957579"));
    }

    #[test]
    fn pic_size() {
        assert_eq!(pic("avatars.yandex.net/a/%%", 200), "https://avatars.yandex.net/a/200x200");
    }

    #[test]
    fn wave_skips_upgrade_promo() {
        let batch = parse_batch(
            &json!({
                "batchId": "b",
                "sequence": [
                    {"track": {"id": 1, "title": "Промокод Upgrade"}},
                    {"track": {"id": 2, "title": "Обычный трек"}},
                ],
            }),
            String::new(),
        )
        .unwrap();
        assert_eq!(batch.tracks.len(), 1);
        assert_eq!(batch.tracks[0].id, "2");

        let promo_only = json!({"batchId": "b", "sequence": [{"track": {"id": 1, "title": "Промокод Upgrade"}}]});
        assert!(parse_batch(&promo_only, String::new()).is_err());
    }

    #[test]
    fn lrclib_record_reads_camel_case() {
        // LRCLib отвечает `trackName`/`syncedLyrics`, а не `track_name`/`synced_lyrics`.
        let r: LrclibRecord = serde_json::from_value(json!({
            "id": 33004016,
            "trackName": "ЧЕТЫРЕ УКРАИНКИ",
            "artistName": "MORGENSTERN",
            "albumName": "ЧЕТЫРЕ УКРАИНКИ",
            "duration": 123.0,
            "instrumental": false,
            "plainLyrics": "Слава, что ты сделал?",
            "syncedLyrics": "[00:09.36] Слава, что ты сделал?\n"
        }))
        .unwrap();
        assert_eq!(r.id, 33004016);
        assert_eq!(r.track_name, "ЧЕТЫРЕ УКРАИНКИ");
        assert_eq!(r.artist_name, "MORGENSTERN");
        assert_eq!(r.album_name, "ЧЕТЫРЕ УКРАИНКИ");
        assert_eq!(r.duration, 123.0);
        assert_eq!(r.plain_lyrics.as_deref(), Some("Слава, что ты сделал?"));
        assert_eq!(r.synced_lyrics.as_deref(), Some("[00:09.36] Слава, что ты сделал?\n"));
    }
}
