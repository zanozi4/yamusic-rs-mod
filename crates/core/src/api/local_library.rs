//! Локальная библиотека для объектов, которых нет в каталоге Яндекса.
//!
//! Удалённые треки и альбомы из открытого каталога замен имеют либо вымышленные id
//! (`60000000…`, `200000000…`), либо реальные id, которых Яндекс больше не отдаёт.
//! Сервер отклоняет `/likes/tracks/add-multiple` и `playlists/.../change-relative`
//! для таких объектов с HTTP 400, а карточку альбома не возвращает в блоках коллекции.
//! Поэтому лайки и добавление в плейлист сохраняются здесь и подмешиваются при чтении
//! «Мне нравится», коллекции, плейлистов и понравившихся плейлистов.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use super::types::{Album, Playlist, Track};
use crate::config::{dir, log};

#[derive(Serialize, Deserialize, Default)]
struct UserLibrary {
    /// Лайкнутые треки, новые сверху.
    liked_tracks: Vec<Track>,
    /// Лайкнутые альбомы, новые сверху.
    liked_albums: Vec<Album>,
    /// Лайкнутые плейлисты, новые сверху (`playlist:UID:KIND`).
    liked_playlists: Vec<Playlist>,
    /// Дополнения к плейлистам: `UID:KIND` → треки в порядке добавления (новые сверху).
    playlist_tracks: HashMap<String, Vec<Track>>,
}

#[derive(Serialize, Deserialize, Default)]
struct LibraryFile {
    users: HashMap<String, UserLibrary>,
}

static LIB: OnceLock<Mutex<LibraryFile>> = OnceLock::new();

fn lib() -> &'static Mutex<LibraryFile> {
    LIB.get_or_init(|| Mutex::new(read_file()))
}

fn path() -> std::path::PathBuf {
    dir().join("local_library.json")
}

fn read_file() -> LibraryFile {
    std::fs::read(path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save(lib: &LibraryFile) {
    let json = serde_json::to_vec(lib).unwrap_or_default();
    let p = path();
    let tmp = p.with_extension("json.tmp");
    if let Ok(mut f) = std::fs::File::create(&tmp) {
        if f.write_all(&json).is_ok() && f.flush().is_ok() && std::fs::rename(&tmp, &p).is_ok() {
            return;
        }
    }
    let _ = std::fs::remove_file(&tmp);
    log("не удалось сохранить local_library.json");
}

fn with_user<R>(uid: &str, f: impl FnOnce(&mut UserLibrary) -> R) -> R {
    let mut all = lib().lock().unwrap();
    let user = all.users.entry(uid.to_string()).or_default();
    let out = f(user);
    save(&all);
    out
}

fn without_save<R>(uid: &str, f: impl FnOnce(Option<&UserLibrary>) -> R) -> R {
    let all = lib().lock().unwrap();
    f(all.users.get(uid))
}

fn same_track(a: &Track, b: &Track) -> bool {
    a.id == b.id && a.album_id == b.album_id
}

/// Лайк или снятие лайка с трека, которого нет в каталоге Яндекса.
pub fn like_track(uid: &str, track: &Track, liked: bool) {
    with_user(uid, |u| {
        if liked {
            let t = track.clone().detached();
            if let Some(pos) = u.liked_tracks.iter().position(|x| same_track(x, &t)) {
                u.liked_tracks.remove(pos);
            }
            u.liked_tracks.insert(0, t);
        } else {
            u.liked_tracks.retain(|x| !same_track(x, track));
        }
    });
}

pub fn liked_tracks(uid: &str) -> Vec<Track> {
    without_save(uid, |u| u.map(|u| u.liked_tracks.clone()).unwrap_or_default())
}

pub fn liked_track_ids(uid: &str) -> HashSet<String> {
    without_save(uid, |u| u.map(|u| u.liked_tracks.iter().map(|t| t.id.clone()).collect()).unwrap_or_default())
}

pub fn like_album(uid: &str, album: &Album, liked: bool) {
    with_user(uid, |u| {
        if liked {
            if let Some(pos) = u.liked_albums.iter().position(|a| a.id == album.id) {
                u.liked_albums.remove(pos);
            }
            u.liked_albums.insert(0, album.clone());
        } else {
            u.liked_albums.retain(|a| a.id != album.id);
        }
    });
}

pub fn liked_albums(uid: &str) -> Vec<Album> {
    without_save(uid, |u| u.map(|u| u.liked_albums.clone()).unwrap_or_default())
}

pub fn liked_album_ids(uid: &str) -> HashSet<String> {
    without_save(uid, |u| u.map(|u| u.liked_albums.iter().map(|a| a.id.clone()).collect()).unwrap_or_default())
}

pub fn like_playlist(uid: &str, playlist: &Playlist, liked: bool) {
    with_user(uid, |u| {
        let target = format!("{}:{}", playlist.uid, playlist.kind);
        if liked {
            if let Some(pos) = u.liked_playlists.iter().position(|p| format!("{}:{}", p.uid, p.kind) == target) {
                u.liked_playlists.remove(pos);
            }
            u.liked_playlists.insert(0, playlist.clone());
        } else {
            u.liked_playlists.retain(|p| format!("{}:{}", p.uid, p.kind) != target);
        }
    });
}

pub fn liked_playlists(uid: &str) -> Vec<Playlist> {
    without_save(uid, |u| u.map(|u| u.liked_playlists.clone()).unwrap_or_default())
}

pub fn liked_playlist_targets(uid: &str) -> HashSet<String> {
    without_save(uid, |u| {
        u.map(|u| u.liked_playlists.iter().map(|p| format!("{}:{}", p.uid, p.kind)).collect()).unwrap_or_default()
    })
}

/// Добавить треки в локальную копию плейлиста `UID:KIND`.
pub fn add_to_playlist(user: &str, kind: &str, tracks: &[Track]) {
    let key = format!("{user}:{kind}");
    with_user(user, |u| {
        let list = u.playlist_tracks.entry(key).or_default();
        for t in tracks {
            if list.iter().any(|x| same_track(x, t)) {
                continue;
            }
            list.insert(0, t.clone().detached());
        }
    });
}

pub fn playlist_tracks(user: &str, kind: &str) -> Vec<Track> {
    let key = format!("{user}:{kind}");
    without_save(user, |u| u.and_then(|u| u.playlist_tracks.get(&key)).cloned().unwrap_or_default())
}

pub fn playlist_has_track(user: &str, kind: &str, track_id: &str) -> bool {
    let key = format!("{user}:{kind}");
    without_save(user, |u| {
        u.and_then(|u| u.playlist_tracks.get(&key)).is_some_and(|list| list.iter().any(|t| t.id == track_id))
    })
}

/// Удалить трек из локальной копии плейлиста. True — трек был найден локально.
pub fn remove_from_playlist(user: &str, kind: &str, track_id: &str) -> bool {
    let key = format!("{user}:{kind}");
    with_user(user, |u| {
        let Some(list) = u.playlist_tracks.get_mut(&key) else { return false };
        let before = list.len();
        list.retain(|t| t.id != track_id);
        before != list.len()
    })
}

/// Очистить локальную библиотеку (для тестов).
pub fn clear_user(uid: &str) {
    let mut all = lib().lock().unwrap();
    all.users.remove(uid);
    save(&all);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::types::Named;

    fn track(id: &str) -> Track {
        Track {
            queue_index: 0,
            playlist_slot: None,
            id: id.into(),
            album_id: Some("100".into()),
            title: format!("Трек {id}"),
            version: String::new(),
            artists: "Исполнитель".into(),
            artist_list: vec![Named { id: "1".into(), name: "Исполнитель".into(), cover: None, cutout: None, various: false, decomposed: vec![] }],
            duration_ms: 1000,
            cover: None,
            cutout: None,
            explicit: false,
            uncensored: true,
            lyrics: false,
            best: false,
            color: None,
            album_title: String::new(),
            year: None,
            position: None,
            batch_id: String::new(),
            mood: None,
            kind: "music".into(),
            disk: None,
            pub_date: None,
            remember_position: false,
            stream_progress: None,
        }
    }

    fn album(id: &str) -> Album {
        Album {
            id: id.into(),
            title: "Альбом".into(),
            artists: "Исполнитель".into(),
            year: None,
            kind: "album".into(),
            cover: None,
            likes: 0,
            label: String::new(),
            label_id: None,
            artist_cover: None,
            artist_list: vec![],
            about: None,
        }
    }

    #[test]
    fn likes_and_playlist_persist() {
        let uid = "__local_library_test__";
        clear_user(uid);
        let t = track("600000001000046");
        like_track(uid, &t, true);
        assert!(liked_track_ids(uid).contains("600000001000046"));
        assert_eq!(liked_tracks(uid).len(), 1);
        like_album(uid, &album("2000000004"), true);
        assert!(liked_album_ids(uid).contains("2000000004"));
        let p = Playlist { uid: "42".into(), kind: "1003".into(), title: "Плейлист".into(), ..Default::default() };
        like_playlist(uid, &p, true);
        assert!(liked_playlist_targets(uid).contains("42:1003"));
        add_to_playlist(uid, "1003", &[t.clone()]);
        assert_eq!(playlist_tracks(uid, "1003").len(), 1);
        assert!(playlist_has_track(uid, "1003", "600000001000046"));
        assert!(remove_from_playlist(uid, "1003", "600000001000046"));
        assert!(!playlist_has_track(uid, "1003", "600000001000046"));
        like_track(uid, &t, false);
        assert!(liked_track_ids(uid).is_empty());
        like_album(uid, &album("2000000004"), false);
        assert!(liked_album_ids(uid).is_empty());
        like_playlist(uid, &p, false);
        assert!(liked_playlist_targets(uid).is_empty());
        clear_user(uid);
    }
}
