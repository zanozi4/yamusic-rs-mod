//! Каталог: альбомы, исполнители, чарт, поиск, лирика, сведения о треках и подкасты.

use reqwest::Method;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::OnceLock;

use super::client::{lrclib_lyrics as lrclib_enabled, now, sign, Api, CLASSIC};
use super::types::{
    album_card, album_tracks, artist_card, cards, lrclib_best, lrclib_convert, lrclib_records, parse_album, parse_artist, parse_credits,
    parse_lrc, parse_playlist, parse_track, plain_text, playlist_card, release_card, results, s, search_history, str_of, yandex_paywall, Album,
    Artist, ArtistFull, Card, ChartTrack, Lyrics, LrclibRecord, Res, Search, SearchLanding, Track, TrackInfo,
};

/// Названия жанров по id, для классического интерфейса.
static GENRES: OnceLock<HashMap<String, String>> = OnceLock::new();

/// «Альтернатива, Русский рэп»; незнакомые жанры пропускаются.
pub fn genre_names(ids: &[String]) -> String {
    let Some(all) = GENRES.get() else { return String::new() };
    ids.iter().filter_map(|id| all.get(id).map(String::as_str)).collect::<Vec<_>>().join(", ")
}

fn collect_genres(list: &Value, out: &mut HashMap<String, String>) {
    for g in list.as_array().into_iter().flatten() {
        let title = [str_of(g, "fullTitle"), str_of(g, "title")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
        out.insert(str_of(g, "id"), title);
        collect_genres(g.get("subGenres").unwrap_or(&Value::Null), out);
    }
}

fn collect_artist_tracks(mut fetch: impl FnMut(usize) -> Res<Value>) -> Res<Vec<Track>> {
    let mut tracks = Vec::new();
    let mut received = 0;
    let mut previous = None;
    for page in 0.. {
        let data = fetch(page)?;
        let Some(items) = data.get("tracks").and_then(Value::as_array) else { break };
        if items.is_empty() || previous.as_ref() == Some(items) {
            break;
        }
        received += items.len();
        tracks.extend(items.iter().filter_map(parse_track));
        let total = data.pointer("/pager/total").and_then(Value::as_u64);
        if total.map_or(items.len() < 100, |total| received as u64 >= total) {
            break;
        }
        previous = Some(items.clone());
    }
    Ok(tracks)
}

impl Api {
    /// Трейлер исполнителя, альбома или плейлиста: заголовок и несколько треков.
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
            history: search_history(&self.get_raw("/landing-blocks/history").unwrap_or_default()),
        })
    }

    /// Очистить историю поиска пользователя.
    pub fn clear_search_history(&self, uid: &str) -> Res<()> {
        let (status, text) = self.send_text(self.desktop_req(Method::GET, &format!("/users/{uid}/search-history/clear")))?;
        if status.is_success() {
            Ok(())
        } else {
            Err(format!("HTTP {status}: {}", text.chars().take(120).collect::<String>()))
        }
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

        let mut studio = by_year(block("artist-studio-albums"));
        let albums = by_year(block("artist-albums"));
        let mut popular: Vec<Track> = tracks.get("tracks").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(parse_track).take(if CLASSIC.load(Ordering::Relaxed) { 10 } else { 5 }).collect()).unwrap_or_default();

        // Вставки из каталога замен: альбомы и популярные треки «призрачных» исполнителей.
        let limit = if CLASSIC.load(Ordering::Relaxed) { 10 } else { 5 };
        let album_ids: Vec<String> = crate::api::uncensor::artist_album_insertions(id)
            .into_iter().map(|x| x.release_id).collect();
        if !album_ids.is_empty() {
            let mut cards = Vec::new();
            if let Ok(v) = self.get("/albums", &[("album-ids", &album_ids.join(","))]) {
                cards.extend(v.as_array().into_iter().flatten().filter(|x| x.get("error").is_none()).filter_map(parse_album).map(|a| album_card(&a)));
            }
            for aid in &album_ids {
                if !cards.iter().any(|c| c.target == super::target::album(aid)) {
                    if let Some(a) = crate::api::uncensor::synthetic_album(aid) {
                        cards.push(album_card(&a));
                    }
                }
            }
            for c in cards.into_iter().rev() {
                if !studio.iter().any(|x| x.target == c.target) && !albums.iter().any(|x| x.target == c.target) {
                    studio.insert(0, c);
                }
            }
        }
        if popular.len() < limit {
            let ins = crate::api::uncensor::artist_insertions_with_index(id);
            let have: HashSet<String> = popular.iter().map(|t| t.id.clone()).collect();
            let missing: Vec<String> = ins.iter()
                .filter(|x| !have.contains(&x.release_id) && crate::api::uncensor::album_patch(&x.release_id).is_none())
                .map(|x| x.release_id.clone())
                .collect();
            if !missing.is_empty() {
                if let Ok(fetched) = self.tracks(&missing) {
                    let by_id: HashMap<String, Track> = fetched.into_iter().map(|t| (t.id.clone(), t)).collect();
                    for x in ins {
                        if popular.len() >= limit { break; }
                        if let Some(t) = by_id.get(&x.release_id) {
                            if !popular.iter().any(|p| p.id == t.id) {
                                popular.push(t.clone());
                            }
                        }
                    }
                }
            }
        }

        Ok(ArtistFull {
            id: a.id.clone(),
            name: a.name.clone(),
            cover: a.cover.clone(),
            color: a.color,
            listeners: info.pointer("/stats/lastMonthListeners").and_then(|x| x.as_u64()),
            popular,
            familiar_tracks: fam.pointer("/collection/trackCount").and_then(|x| x.as_u64()).unwrap_or(0)
                + fam.pointer("/wave/trackCount").and_then(|x| x.as_u64()).unwrap_or(0),
            familiar_albums: fam.pointer("/collection/albumCount").and_then(|x| x.as_u64()).unwrap_or(0),
            studio: by_year(studio),
            albums: by_year(albums),
            playlists: block("artist-playlists"),
            compilations: block("artist-compilations"),
            similar: block("similar-artists"),
            release: self.get_raw(&format!("/artists/{id}/blocks/artist-release")).ok().and_then(|v| release_card(&v)),
        })
    }

    /// Всё содержимое блока лендинга: первая страница, 100 карточек.
    pub fn block_entities(&self, id: &str) -> Res<Vec<Card>> {
        Ok(cards(&self.get_raw(&format!("/landing/block/{id}/entities?page=0&pageSize=100"))?))
    }

    /// Подкатегория подкастов (`/non-music/category/<id>/albums`): название и подкасты.
    pub fn nonmusic_category(&self, id: &str) -> Res<(String, Vec<Card>)> {
        let v = self.get_raw(&format!("/non-music/category/{id}/albums"))?;
        let ids: Vec<String> = v.get("albums").and_then(|a| a.as_array()).into_iter().flatten().filter_map(|x| s(Some(x))).collect();
        let mut cards = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(100) {
            let v = self.get("/albums", &[("album-ids", &chunk.join(","))])?;
            cards.extend(v.as_array().into_iter().flatten().filter_map(parse_album).map(|a| album_card(&a)));
        }
        Ok((str_of(&v, "title"), cards))
    }

    /// «Моя полка» (`/collection/shelf` оригинала): недавно прослушанное и отложенное.
    pub fn bookshelf(&self) -> Res<Vec<(String, Vec<Card>)>> {
        ["recently-played", "liked"]
            .iter()
            .map(|part| {
                let v = self.get_raw(&format!("/non-music/bookshelf/{part}"))?;
                let cards = v
                    .get("entities")
                    .and_then(|e| e.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|e| parse_album(e.get("album")?))
                    .map(|a| album_card(&a))
                    .collect();
                Ok((str_of(&v, "title"), cards))
            })
            .collect()
    }

    /// «Новые выпуски» с полки: выпуски из блоков `non-music/new-episodes`.
    pub fn new_episodes(&self) -> Res<(String, Vec<Track>)> {
        let v = self.get_raw("/non-music/new-episodes")?;
        let tracks = v
            .get("blocks")
            .and_then(|b| b.as_array())
            .into_iter()
            .flatten()
            .filter_map(|b| b.get("entities")?.as_array())
            .flatten()
            .filter_map(|e| parse_track(e.get("track")?))
            .collect();
        Ok((str_of(&v, "title"), tracks))
    }

    /// Подборка (`/tag/autumn`): название тега и его плейлисты.
    pub fn tag_playlists(&self, id: &str) -> Res<(String, Vec<Card>)> {
        let v = self.get_raw(&format!("/tags/{id}/playlist-ids"))?;
        let title = v.pointer("/tag/name").and_then(|t| t.as_str()).unwrap_or("").to_string();
        let ids: Vec<String> = v
            .get("ids")
            .and_then(|i| i.as_array())
            .into_iter()
            .flatten()
            .filter_map(|x| Some(format!("{}:{}", s(x.get("uid"))?, s(x.get("kind"))?)))
            .collect();
        if ids.is_empty() {
            return Ok((title, Vec::new()));
        }
        let v = self.get_raw(&format!("/playlists?resumeStream=false&playlistIds={}", ids.join(",")))?;
        let cards = v
            .get("playlists")
            .and_then(|p| p.as_array())
            .into_iter()
            .flatten()
            .filter_map(|x| Some(Card { likes: x.get("likesCount").and_then(|l| l.as_u64()), ..playlist_card(&parse_playlist(x)?) }))
            .collect();
        Ok((title, cards))
    }

    /// Пост (`/post/ID`, FeedPromoPage оригинала): заголовок, описание и его плейлисты, альбомы или исполнители.
    pub fn promotion(&self, id: &str) -> Res<(String, String, Vec<Card>)> {
        let v = self.get_raw(&format!("/feed/promotions/{id}"))?;
        let kind = str_of(&v, "promotionType");
        let items = v.get(&kind).and_then(Value::as_array).cloned().unwrap_or_default();
        let cards = items.iter().filter_map(|item| promotion_card(&kind, item)).collect();
        Ok((str_of(&v, "title"), str_of(&v, "description"), cards))
    }

    /// Все альбомы исполнителя: discography-albums, direct-albums или also-albums.
    pub fn artist_albums(&self, id: &str, path: &str) -> Res<Vec<Card>> {
        let v = self.get_raw(&format!("/artists/{id}/{path}?page=0&page-size=200&sort-by=year"))?;
        let mut out: Vec<Card> = v.get("albums").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(parse_album).map(|a| album_card(&a)).collect()).unwrap_or_default();
        // Добавить альбомы из каталога замен в дискографию исполнителя.
        if path.contains("albums") && super::client::uncensor_enabled() {
            let extra: Vec<String> = crate::api::uncensor::artist_album_insertions(id)
                .into_iter().map(|x| x.release_id).collect();
            if !extra.is_empty() {
                let mut add = Vec::new();
                if let Ok(v2) = self.get("/albums", &[("album-ids", &extra.join(","))]) {
                    add.extend(v2.as_array().into_iter().flatten().filter(|x| x.get("error").is_none()).filter_map(parse_album).map(|a| album_card(&a)));
                }
                for aid in &extra {
                    if !add.iter().any(|c| c.target == super::target::album(aid)) && !out.iter().any(|c| c.target == super::target::album(aid)) {
                        if let Some(a) = crate::api::uncensor::synthetic_album(aid) {
                            add.push(album_card(&a));
                        }
                    }
                }
                for c in add.into_iter().rev() {
                    out.insert(0, c);
                }
            }
        }
        Ok(out)
    }

    pub fn label_albums(&self, id: &str, limit: usize, by_popularity: bool) -> Res<Vec<Card>> {
        let page_size = limit.to_string();
        let sort = if by_popularity { "rating" } else { "year" };
        let v = self.get(&format!("/labels/{id}/albums"), &[("page", "0"), ("pageSize", &page_size), ("sortBy", sort), ("sortOrder", "desc")])?;
        Ok(v.get("albums").and_then(Value::as_array).into_iter().flatten().filter_map(parse_album).map(|a| album_card(&a)).collect())
    }

    pub fn label_artists(&self, id: &str, limit: usize) -> Res<Vec<Card>> {
        let page_size = limit.to_string();
        let v = self.get(&format!("/labels/{id}/artists"), &[("page", "0"), ("pageSize", &page_size)])?;
        Ok(v.get("artists").and_then(Value::as_array).into_iter().flatten().filter_map(parse_artist).map(|a| artist_card(&a)).collect())
    }

    pub fn similar_artists(&self, id: &str) -> Res<Vec<Card>> {
        let v = self.get_raw(&format!("/artists/{id}/similar"))?;
        Ok(v.get("similarArtists")
            .and_then(|a| a.as_array())
            .map(|a| a.iter().filter_map(parse_artist).map(|a| artist_card(&a)).collect())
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

    pub fn tracks(&self, ids: &[String]) -> Res<Vec<Track>> {
        let mut out = Vec::with_capacity(ids.len());
        let mut last_err = None;
        // Яндекс отвечает 400 на целый чанк, если в нём есть синтетические id из каталога замен,
        // поэтому отправляем на сервер только реальные id.
        let real: Vec<&String> = ids.iter().filter(|id| !crate::api::uncensor::is_synthetic_track_id(id)).collect();
        for chunk in real.chunks(250) {
            let joined = chunk.iter().map(|id| id.as_str()).collect::<Vec<_>>().join(",");
            match self.send(self.req(Method::POST, "/tracks").form(&[("track-ids", joined)])) {
                Ok(v) => {
                    if let Some(a) = v.as_array() {
                        out.extend(a.iter().filter_map(parse_track));
                    }
                }
                Err(e) => last_err = Some(e),
            }
        }
        // Fill missing tracks from uncensor catalog (deleted/censored tracks).
        if out.len() < ids.len() {
            let mut have: HashSet<String> = out.iter().map(|t| t.id.clone()).collect();
            for id in ids {
                if !have.contains(id) {
                    if let Some(t) = crate::api::uncensor::synthetic_track(id) {
                        out.push(t);
                        have.insert(id.clone());
                    }
                }
            }
            // Keep original order where possible.
            let pos: HashMap<&str, usize> = ids.iter().enumerate().map(|(i, id)| (id.as_str(), i)).collect();
            out.sort_by_key(|t| pos.get(t.id.as_str()).copied().unwrap_or(usize::MAX));
        }
        if out.is_empty() {
            if let Some(e) = last_err { return Err(e); }
        }
        Ok(out)
    }

    pub fn search(&self, text: &str, kind: &str) -> Res<Search> {
        let v = self.get("/search", &[("text", text), ("type", kind), ("page", "0"), ("nocorrect", "false")])?;
        let mut out = parse_search(&v);
        merge_uncensor_search(self, text, kind, &mut out);
        Ok(out)
    }

    /// Подсказки поиска: лучший результат и варианты запроса.
    pub fn search_suggest(&self, part: &str) -> Res<(Option<Card>, Vec<String>)> {
        let v = self.get("/search/suggest", &[("part", part)])?;
        let mut best = v.get("best").and_then(|b| {
            let item = b.get("result")?;
            Some(match b.get("type")?.as_str()? {
                "artist" => Card { subtitle: "исполнитель".into(), ..artist_card(&parse_artist(item)?) },
                "album" | "podcast" => Card { subtitle: "альбом".into(), ..album_card(&parse_album(item)?) },
                "playlist" => Card { subtitle: "плейлист".into(), ..playlist_card(&parse_playlist(item)?) },
                "track" => {
                    let t = parse_track(item)?;
                    Card {
                        title: t.title,
                        subtitle: "трек".into(),
                        covers: t.cover.into_iter().collect(),
                        target: super::target::album(&t.album_id?),
                        ..Default::default()
                    }
                }
                _ => return None,
            })
        });
        let words: Vec<String> = super::uncensor::norm_text(part).split_whitespace().map(String::from).collect();
        if super::client::uncensor_enabled() && !words.is_empty() {
            let ix = super::uncensor::search_index(self);
            let joined = words.join(" ");
            if let Some((e, _)) = super::uncensor::match_items(&ix.artists, &words, 1).into_iter().next() {
                if best.is_none() || e.title == joined {
                    if let Some(a) = e.artist {
                        best = Some(Card { subtitle: "исполнитель".into(), uncensored: true, ..artist_card(&a) });
                    }
                }
            }
        }
        let texts = v.get("suggestions").and_then(|s| s.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect());
        Ok((best, texts.unwrap_or_default()))
    }

    /// Страница классического интерфейса: десктопному клиенту блоки приходят урезанными.
    pub fn classic_landing(&self, path: &str) -> Res<Value> {
        self.get(path, &[])
    }

    /// Названия жанров; загружаются один раз за запуск.
    pub fn load_genres(&self) -> Res<()> {
        if GENRES.get().is_none() {
            let mut out = HashMap::new();
            collect_genres(&self.get("/genres", &[])?, &mut out);
            let _ = GENRES.set(out);
        }
        Ok(())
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
        let mut tracks = collect_artist_tracks(|page| self.get_raw(&format!("/artists/{id}/tracks?page={page}&page-size=100")))?;
        if super::client::uncensor_enabled() {
            let ins = super::uncensor::artist_insertions_with_index(id);
            let have: HashSet<String> = tracks.iter().map(|t| t.id.clone()).collect();
            let missing: Vec<String> = ins.iter().map(|x| x.release_id.clone()).filter(|rid| !have.contains(rid)).collect();
            if !missing.is_empty() {
                let by_id: HashMap<String, Track> = self.tracks(&missing)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|t| (t.id.clone(), t))
                    .collect();
                for x in ins {
                    if let Some(t) = by_id.get(&x.release_id) {
                        super::uncensor::insert_at(&mut tracks, t.clone(), x.index);
                    }
                }
            }
        }
        Ok(tracks)
    }

    pub fn album(&self, id: &str) -> Res<(Album, Vec<Track>)> {
        // Яндекс на несуществующий альбом отвечает 200 с `{"error":"not-found"}` —
        // такой ответ нельзя принимать за данные альбома.
        let remote = self.get(&format!("/albums/{id}/with-tracks"), &[]).ok()
            .filter(|v| v.get("error").is_none() && v.get("title").is_some());
        let catalog_ids = crate::api::uncensor::album_track_ids(id);
        if let Some(v) = remote {
            let mut album = parse_album(&v).ok_or("Нет данных об альбоме")?;
            crate::api::uncensor::apply_album_patch(&mut album);
            let mut tracks = album_tracks(&v);
            // Дособираем треки из каталога замен, если их нет в ответе сервера.
            let have: HashSet<String> = tracks.iter().map(|t| t.id.clone()).collect();
            let missing: Vec<String> = catalog_ids.iter().filter(|tid| !have.contains(*tid)).cloned().collect();
            if !missing.is_empty() {
                if let Ok(extra) = self.tracks(&missing) {
                    let mut by_id: HashMap<String, Track> = extra.into_iter().map(|t| (t.id.clone(), t)).collect();
                    for tid in &catalog_ids {
                        if let Some(t) = by_id.remove(tid) {
                            tracks.push(t);
                        }
                    }
                }
            }
            return Ok((album, tracks));
        }
        let album = crate::api::uncensor::synthetic_album(id).ok_or("Нет данных об альбоме")?;
        let tracks = if catalog_ids.is_empty() {
            Vec::new()
        } else {
            self.tracks(&catalog_ids).unwrap_or_default()
        };
        Ok((album, tracks))
    }

    /// Сначала текст Яндекса, потом LRCLib. Важно именно не подделывать таймкоды:
    /// «Текстомузыка» живёт реальными метками строк, по ним же клик перематывает трек.
    /// Обычный текст без меток остаётся обычным текстом.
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
        if lrclib_enabled() {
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
                    .timeout(std::time::Duration::from_secs(5))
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
            ("duration".into(), duration),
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

    /// Участники записи для окна «О треке».
    pub fn track_credits(&self, id: &str) -> Res<Vec<(String, String)>> {
        Ok(parse_credits(&self.get(&format!("/tracks/{id}/credits"), &[])?))
    }

    /// `tracks/{id}:{albumId}/full-info`: описание и альбом выпуска или главы.
    pub fn track_full_info(&self, id: &str, album: Option<&str>) -> Res<TrackInfo> {
        let path = match album {
            Some(a) => format!("/tracks/{id}:{a}/full-info"),
            None => format!("/tracks/{id}/full-info"),
        };
        let v = self.get(&path, &[])?;
        let t = v.get("track").unwrap_or(&v);
        let album = t.pointer("/albums/0");
        Ok(TrackInfo {
            short_description: str_of(t, "shortDescription"),
            album_id: album.and_then(|a| s(a.get("id"))),
            album_title: album.map(|a| str_of(a, "title")).unwrap_or_default(),
        })
    }

    /// Описание выпуска (`tracks/{id}/supplement`), текстом.
    pub fn track_supplement(&self, id: &str) -> Res<String> {
        let v = self.get(&format!("/tracks/{id}/supplement"), &[])?;
        Ok(plain_text(&str_of(&v, "description")))
    }
}


fn parse_search(v: &Value) -> Search {
    Search {
        tracks: results(v, "tracks", parse_track),
        artists: results(v, "artists", parse_artist),
        albums: results(v, "albums", parse_album),
        playlists: results(v, "playlists", parse_playlist),
        podcasts: results(v, "podcasts", parse_album),
        podcast_episodes: results(v, "podcast_episodes", parse_track),
    }
}

/// Добавить в результаты поиска «призрачные» исполнителей, треки и альбомы из каталога замен.
fn merge_uncensor_search(api: &Api, text: &str, kind: &str, out: &mut Search) {
    if !super::client::uncensor_enabled() { return; }
    let words: Vec<String> = super::uncensor::norm_text(text).split_whitespace().map(String::from).collect();
    if words.is_empty() { return; }
    let want = |t: &str| kind.is_empty() || kind == "all" || kind.split(',').any(|k| k == t);
    let ix = super::uncensor::search_index(api);

    if want("artist") {
        let have: HashSet<String> = out.artists.iter().map(|a| a.id.clone()).collect();
        let mut add = Vec::new();
        for (e, _) in super::uncensor::match_items(&ix.artists, &words, 3) {
            if !have.contains(&e.id) {
                if let Some(a) = e.artist { add.push(a); }
            }
        }
        out.artists.splice(0..0, add);
    }
    if want("track") {
        let have: HashSet<String> = out.tracks.iter().map(|t| t.id.clone()).collect();
        let mut add = Vec::new();
        for (e, _) in super::uncensor::match_items(&ix.tracks, &words, 10) {
            if !have.contains(&e.id) {
                if let Some(t) = e.track { add.push(t); }
            }
        }
        out.tracks.splice(0..0, add);
    }
    if want("album") {
        let have: HashSet<String> = out.albums.iter().map(|a| a.id.clone()).collect();
        let mut add = Vec::new();
        for (e, _) in super::uncensor::match_items(&ix.albums, &words, 5) {
            if !have.contains(&e.id) {
                if let Some(a) = e.album { add.push(a); }
            }
        }
        out.albums.splice(0..0, add);
    }
}

/// Карточка из списка поста: `{"playlist": …}`, `{"album": …}` или `{"artist": …}`.
// Десктопному клиенту элементы приходят без обёртки `{"album": …}`, мобильному — с ней.
fn promotion_card(kind: &str, item: &Value) -> Option<Card> {
    match kind {
        "playlists" => Some(playlist_card(&parse_playlist(item.get("playlist").unwrap_or(item))?)),
        "albums" => Some(album_card(&parse_album(item.get("album").unwrap_or(item))?)),
        _ => Some(artist_card(&parse_artist(item.get("artist").unwrap_or(item))?)),
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artist_catalog_keeps_server_order_beyond_ten_pages() {
        let tracks = collect_artist_tracks(|page| {
            let first = page * 100;
            let tracks: Vec<_> = (first..(first + 100).min(1002))
                .map(|i| serde_json::json!({"id": 2000 - i, "title": "Track"}))
                .collect();
            Ok(serde_json::json!({"tracks": tracks, "pager": {"total": 1002}}))
        })
        .unwrap();
        assert_eq!(tracks.len(), 1002);
        assert!(tracks.iter().enumerate().all(|(i, t)| t.id == (2000 - i).to_string()));
    }

    #[test]
    fn promotion_items_with_and_without_wrapper() {
        let album = serde_json::json!({"id": 45032928, "title": "HYPNOTIZE", "artists": [{"id": 8735506, "name": "Fobos Hailey"}]});
        let flat = promotion_card("albums", &album).unwrap();
        let wrapped = promotion_card("albums", &serde_json::json!({"album": album})).unwrap();
        assert_eq!((flat.title.as_str(), wrapped.title.as_str()), ("HYPNOTIZE", "HYPNOTIZE"));
    }

    #[test]
    fn search_parses_podcasts_and_episodes() {
        let v = serde_json::json!({
            "podcasts": {"results": [{"id": 10, "title": "Подкаст", "type": "podcast"}]},
            "podcast_episodes": {"results": [{"id": 20, "title": "Выпуск", "type": "podcast-episode", "albums": [{"id": 10, "title": "Подкаст"}]}]},
        });
        let r = parse_search(&v);
        assert_eq!(r.podcasts.len(), 1);
        assert_eq!((r.podcasts[0].id.as_str(), r.podcasts[0].kind.as_str()), ("10", "podcast"));
        assert_eq!(r.podcast_episodes.len(), 1);
        assert_eq!((r.podcast_episodes[0].id.as_str(), r.podcast_episodes[0].album_title.as_str()), ("20", "Подкаст"));
    }
}
