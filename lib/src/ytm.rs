use crate::remote::{Playlist, Track, post_music, safe_thumb, valid_id, web_remix};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use jarvis_home_common::{now, random};
use reqwest::{Client, Url, header::HeaderMap};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::{Read, Write},
    path::Path,
    time::Duration,
};

pub const YTM_CATALOG_CACHE_FILE: &str = "ytm-catalog-cache.json.gz";
pub const YTM_CATALOG_TTL_SECS: u64 = 1800; // 30m

pub const PARAMS_SONGS: &str = "EgWKAQIIAWoKEAkQChAFEAMQBA==";
pub const PARAMS_ARTISTS: &str = "EgWKAQIgAWoKEAkQChAFEAMQBA==";
pub const PARAMS_ALBUMS: &str = "EgWKAQIYAWoKEAkQChAFEAMQBA==";
pub const PARAMS_FEATURED_PLAYLISTS: &str = "EgeKAQQoADgBagwQDhAKEAMQBRAJEAQ%3D";
pub const PARAMS_COMMUNITY_PLAYLISTS: &str = "EgeKAQQoAEABagwQDhAKEAMQBRAJEAQ%3D";

pub const SUPERMIX_PLAYLIST_ID: &str = "RDTMAK5uy_kset8DisdE7LSD4TNjEVvrKRTmG7a56sY";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonalMix {
    pub key: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subtitle: String,
    pub playlist_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mix_index: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoodChip {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub params: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub browse_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mixes: Vec<PersonalMix>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeasonalShelf {
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub browse_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub params: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub playlists: Vec<PersonalMix>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunerChip {
    pub preset: String,
    pub label: String,
    pub playlist_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub params: String,
    #[serde(default)]
    pub selected: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RadioPage {
    pub tracks: Vec<Track>,
    pub continuation: String,
    pub chips: Vec<TunerChip>,
    pub playlist_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArtistMixes {
    pub artist_name: String,
    pub radio_playlist_id: Option<String>,
    pub shuffle_playlist_id: Option<String>,
    pub browse_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HomeCatalog {
    pub logged_out: bool,
    pub mixes: Vec<PersonalMix>,
    pub moods: Vec<MoodChip>,
    pub seasonal: Vec<SeasonalShelf>,
    pub editorial: Vec<PersonalMix>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogCache {
    pub fetched_at_unix: u64,
    pub authed: bool,
    pub cookies_expired: bool,
    #[serde(default)]
    pub mixes: Vec<PersonalMix>,
    #[serde(default)]
    pub moods: Vec<MoodChip>,
    #[serde(default)]
    pub seasonal: Vec<SeasonalShelf>,
    #[serde(default)]
    pub playlists: Vec<Playlist>,
    #[serde(default)]
    pub editorial: Vec<PersonalMix>,
}

impl CatalogCache {
    pub fn is_fresh(&self) -> bool {
        let now_sec = (now() / 1000).max(0) as u64;
        self.fetched_at_unix > 0 && now_sec.saturating_sub(self.fetched_at_unix) < YTM_CATALOG_TTL_SECS
    }

    pub fn has_content(&self) -> bool {
        !self.mixes.is_empty()
            || !self.moods.is_empty()
            || !self.seasonal.is_empty()
            || !self.playlists.is_empty()
            || self.cookies_expired
    }
}

pub fn load_catalog_cache(path: &Path) -> Option<CatalogCache> {
    let raw = std::fs::read(path).ok()?;
    let mut dec = GzDecoder::new(&raw[..]);
    let mut json_bytes = Vec::new();
    dec.read_to_end(&mut json_bytes).ok()?;
    let cache: CatalogCache = serde_json::from_slice(&json_bytes).ok()?;
    (cache.is_fresh() && cache.has_content()).then_some(cache)
}

pub fn save_catalog_cache(path: &Path, cache: &CatalogCache) {
    if !cache.has_content() {
        return;
    }
    let Ok(json_bytes) = serde_json::to_vec(cache) else {
        return;
    };
    let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
    if enc.write_all(&json_bytes).is_err() {
        return;
    }
    let Ok(compressed) = enc.finish() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("gz.tmp");
    if std::fs::write(&tmp, compressed).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        let _ = std::fs::rename(&tmp, path);
    }
}

pub fn remove_catalog_cache(path: &Path) {
    let _ = std::fs::remove_file(path);
}

// ---------------------------------------------------------------------------
// Text / JSON extraction helpers
// ---------------------------------------------------------------------------

fn runs_text(v: &Value) -> String {
    if let Some(s) = v.as_str().or_else(|| v["simpleText"].as_str()) {
        return s.trim().to_string();
    }
    v["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["text"].as_str())
        .collect::<String>()
        .trim()
        .to_string()
}

fn is_logged_out(data: &Value) -> bool {
    data["responseContext"]["mainAppWebResponseContext"]["loggedOut"] == true
}

pub fn normalize_mood_key(label: &str) -> Option<&'static str> {
    let lower = label.trim().to_lowercase();
    match lower.as_str() {
        "энергия" | "бодрость" | "заряд" | "energize" | "energy" => Some("energy"),
        "тренировка" | "спорт" | "workout" | "fitness" => Some("workout"),
        "расслабление" | "отдых" | "релакс" | "relax" | "chill" => Some("relax"),
        "хорошее настроение" | "позитив" | "feel good" | "happy" => Some("feel_good"),
        "вечеринка" | "тусовка" | "party" => Some("party"),
        "сон" | "для сна" | "sleep" => Some("sleep"),
        "романтика" | "любовь" | "romance" => Some("romance"),
        "концентрация" | "фокус" | "работа" | "учёба" | "focus" => Some("focus"),
        "грусть" | "грустное" | "меланхолия" | "sad" => Some("sad"),
        "в дорогу" | "дорога" | "commute" | "driving" => Some("commute"),
        _ => None,
    }
}

pub fn mood_russian_label(key: &str) -> &'static str {
    match key {
        "energy" => "Энергия",
        "workout" => "Тренировка",
        "relax" => "Расслабление",
        "feel_good" => "Хорошее настроение",
        "party" => "Вечеринка",
        "sleep" => "Сон",
        "romance" => "Романтика",
        "focus" => "Концентрация",
        "sad" => "Грусть",
        "commute" => "В дорогу",
        _ => "Настроение",
    }
}

pub fn normalize_tuner_preset(label: &str) -> &'static str {
    let lower = label.trim().to_lowercase();
    match lower.as_str() {
        "все" | "all" => "all",
        "знакомые" | "знакомое" | "familiar" => "familiar",
        "популярные" | "популярное" | "popular" => "popular",
        "открытия" | "новое" | "discover" => "discover",
        "редкие треки" | "редкие" | "deep cuts" => "deep_cuts",
        "вечеринка" | "party" | "upbeat" | "бодрое" => "party",
        "тренировка" | "workout" => "workout",
        "концентрация" | "фокус" | "focus" => "focus",
        "2010-е" | "2010s" | "2010-х" => "2010s",
        "2020-е" | "2020s" | "2020-х" => "2020s",
        _ => "genre",
    }
}

fn is_seasonal_title(title: &str) -> bool {
    let l = title.to_lowercase();
    [
        "new year",
        "новый год",
        "новогодн",
        "christmas",
        "рождеств",
        "holiday",
        "праздни",
        "halloween",
        "хэллоуин",
        "winter",
        "зимн",
        "summer",
        "летн",
        "valentine",
    ]
    .iter()
    .any(|kw| l.contains(kw))
}

fn classify_personal_mix(title: &str, playlist_id: &str) -> Option<(String, Option<u8>)> {
    let l = title.trim().to_lowercase();
    if l.contains("супермикс") || l.contains("supermix") || playlist_id == SUPERMIX_PLAYLIST_ID {
        return Some(("supermix".into(), None));
    }
    if l.contains("рекомендации для вас") || l.contains("discover mix") || l == "discover" {
        return Some(("discover".into(), None));
    }
    if l.contains("новых релизов") || l.contains("new release mix") || l.contains("новинки") {
        return Some(("new_releases".into(), None));
    }
    if l.contains("риплей") || l.contains("replay mix") || l.contains("на повторе") {
        return Some(("replay".into(), None));
    }
    if l.starts_with("мой микс") || l.starts_with("my mix") {
        let idx = l
            .split_whitespace()
            .filter_map(|w| w.parse::<u8>().ok())
            .find(|&n| (1..=6).contains(&n));
        if let Some(n) = idx {
            return Some(("my_mix".into(), Some(n)));
        }
    }
    None
}

fn extract_playlist_id_from_item(item: &Value) -> Option<String> {
    let candidates = [
        item["navigationEndpoint"]["watchPlaylistEndpoint"]["playlistId"].as_str(),
        item["navigationEndpoint"]["watchEndpoint"]["playlistId"].as_str(),
        item["thumbnailOverlay"]["musicItemThumbnailOverlayRenderer"]["content"]
            ["musicPlayButtonRenderer"]["playNavigationEndpoint"]["watchPlaylistEndpoint"]
            ["playlistId"]
            .as_str(),
        item["thumbnailOverlay"]["musicItemThumbnailOverlayRenderer"]["content"]
            ["musicPlayButtonRenderer"]["playNavigationEndpoint"]["watchEndpoint"]["playlistId"]
            .as_str(),
        item["overlay"]["musicItemThumbnailOverlayRenderer"]["content"]["musicPlayButtonRenderer"]
            ["playNavigationEndpoint"]["watchPlaylistEndpoint"]["playlistId"]
            .as_str(),
        item["overlay"]["musicItemThumbnailOverlayRenderer"]["content"]["musicPlayButtonRenderer"]
            ["playNavigationEndpoint"]["watchEndpoint"]["playlistId"]
            .as_str(),
    ];
    for c in candidates.into_iter().flatten() {
        if !c.is_empty() {
            return Some(c.to_string());
        }
    }
    // Check browseId starting with VL (e.g. VLRDTMAK5uy_... or VLPL...)
    if let Some(bid) = item["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str()
        && let Some(stripped) = bid.strip_prefix("VL")
        && !stripped.is_empty()
    {
        return Some(stripped.to_string());
    }
    None
}

fn extract_two_row_mix(two_row: &Value) -> Option<PersonalMix> {
    let title = runs_text(&two_row["title"]);
    if title.is_empty() {
        return None;
    }
    let playlist_id = extract_playlist_id_from_item(two_row)?;
    let subtitle = runs_text(&two_row["subtitle"]);
    let (key, mix_index) = classify_personal_mix(&title, &playlist_id)
        .unwrap_or_else(|| ("editorial".into(), None));
    Some(PersonalMix {
        key,
        title,
        subtitle,
        playlist_id,
        mix_index,
    })
}

// ---------------------------------------------------------------------------
// Parsers
// ---------------------------------------------------------------------------

pub fn parse_home(data: &Value) -> HomeCatalog {
    let mut catalog = HomeCatalog {
        logged_out: is_logged_out(data),
        ..Default::default()
    };
    let mut seen_mix_ids = HashSet::new();
    let mut seen_mood_keys = HashSet::new();
    let mut seen_editorial_ids = HashSet::new();

    fn walk_home(
        v: &Value,
        catalog: &mut HomeCatalog,
        seen_mix_ids: &mut HashSet<String>,
        seen_mood_keys: &mut HashSet<String>,
        seen_editorial_ids: &mut HashSet<String>,
        depth: u8,
    ) {
        if depth > 24 {
            return;
        }
        match v {
            Value::Array(arr) => {
                for item in arr {
                    walk_home(item, catalog, seen_mix_ids, seen_mood_keys, seen_editorial_ids, depth + 1);
                }
            }
            Value::Object(map) => {
                if let Some(chip) = map.get("chipCloudChipRenderer") {
                    let label = runs_text(&chip["text"]);
                    let browse = &chip["navigationEndpoint"]["browseEndpoint"];
                    let params = browse["params"].as_str().unwrap_or_default().to_string();
                    let browse_id = browse["browseId"]
                        .as_str()
                        .unwrap_or("FEmusic_home")
                        .to_string();
                    if let Some(key) = normalize_mood_key(&label)
                        && !params.is_empty()
                        && seen_mood_keys.insert(key.to_string())
                    {
                        catalog.moods.push(MoodChip {
                            key: key.to_string(),
                            label,
                            params,
                            browse_id,
                            mixes: Vec::new(),
                        });
                    }
                    return;
                }
                if let Some(shelf) = map.get("musicCarouselShelfRenderer") {
                    let header_title = runs_text(
                        &shelf["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"],
                    );
                    let shelf_seasonal = is_seasonal_title(&header_title);
                    let mut seasonal_playlists = Vec::new();
                    for content in shelf["contents"].as_array().into_iter().flatten() {
                        if let Some(two_row) = content.get("musicTwoRowItemRenderer")
                            && let Some(mix) = extract_two_row_mix(two_row)
                        {
                            if shelf_seasonal {
                                seasonal_playlists.push(mix);
                            } else if mix.key != "editorial" {
                                if seen_mix_ids.insert(mix.playlist_id.clone()) {
                                    catalog.mixes.push(mix);
                                }
                            } else if mix.playlist_id.starts_with("RDCLAK5uy_")
                                || mix.playlist_id.starts_with("RDTMAK5uy_")
                            {
                                if seen_editorial_ids.insert(mix.playlist_id.clone()) {
                                    catalog.editorial.push(mix);
                                }
                            }
                        }
                    }
                    if shelf_seasonal && !seasonal_playlists.is_empty() {
                        catalog.seasonal.push(SeasonalShelf {
                            title: header_title,
                            browse_id: String::new(),
                            params: String::new(),
                            playlists: seasonal_playlists,
                        });
                    }
                    return;
                }
                if let Some(two_row) = map.get("musicTwoRowItemRenderer") {
                    if let Some(mix) = extract_two_row_mix(two_row) {
                        if mix.key != "editorial" {
                            if seen_mix_ids.insert(mix.playlist_id.clone()) {
                                catalog.mixes.push(mix);
                            }
                        } else if (mix.playlist_id.starts_with("RDCLAK5uy_")
                            || mix.playlist_id.starts_with("RDTMAK5uy_"))
                            && seen_editorial_ids.insert(mix.playlist_id.clone())
                        {
                            catalog.editorial.push(mix);
                        }
                    }
                    return;
                }
                for val in map.values() {
                    walk_home(val, catalog, seen_mix_ids, seen_mood_keys, seen_editorial_ids, depth + 1);
                }
            }
            _ => {}
        }
    }

    walk_home(
        data,
        &mut catalog,
        &mut seen_mix_ids,
        &mut seen_mood_keys,
        &mut seen_editorial_ids,
        0,
    );
    // Sort personal mixes predictably: supermix, discover, new_releases, replay, my_mix 1..6
    catalog.mixes.sort_by_key(|m| match m.key.as_str() {
        "supermix" => (0u8, 0u8),
        "discover" => (1, 0),
        "new_releases" => (2, 0),
        "replay" => (3, 0),
        "my_mix" => (4, m.mix_index.unwrap_or(9)),
        _ => (9, 0),
    });
    catalog
}

pub fn parse_moods_and_genres(data: &Value) -> (Vec<MoodChip>, Vec<SeasonalShelf>) {
    let mut moods = Vec::new();
    let mut seasonal = Vec::new();
    let mut seen_mood = HashSet::new();
    let mut seen_seasonal = HashSet::new();

    fn walk(
        v: &Value,
        moods: &mut Vec<MoodChip>,
        seasonal: &mut Vec<SeasonalShelf>,
        seen_mood: &mut HashSet<String>,
        seen_seasonal: &mut HashSet<String>,
        depth: u8,
    ) {
        if depth > 24 {
            return;
        }
        match v {
            Value::Array(arr) => {
                for item in arr {
                    walk(item, moods, seasonal, seen_mood, seen_seasonal, depth + 1);
                }
            }
            Value::Object(map) => {
                if let Some(btn) = map.get("musicNavigationButtonRenderer") {
                    let label = runs_text(&btn["buttonText"]);
                    let ep = &btn["clickCommand"]["browseEndpoint"];
                    let browse_id = ep["browseId"].as_str().unwrap_or_default().to_string();
                    let params = ep["params"].as_str().unwrap_or_default().to_string();
                    if !label.is_empty() && !params.is_empty() {
                        if let Some(key) = normalize_mood_key(&label) {
                            if seen_mood.insert(key.to_string()) {
                                moods.push(MoodChip {
                                    key: key.to_string(),
                                    label,
                                    params,
                                    browse_id,
                                    mixes: Vec::new(),
                                });
                            }
                        } else if is_seasonal_title(&label) && seen_seasonal.insert(params.clone())
                        {
                            seasonal.push(SeasonalShelf {
                                title: label,
                                browse_id,
                                params,
                                playlists: Vec::new(),
                            });
                        }
                    }
                    return;
                }
                for val in map.values() {
                    walk(val, moods, seasonal, seen_mood, seen_seasonal, depth + 1);
                }
            }
            _ => {}
        }
    }

    walk(
        data,
        &mut moods,
        &mut seasonal,
        &mut seen_mood,
        &mut seen_seasonal,
        0,
    );
    (moods, seasonal)
}

pub fn parse_mood_category(data: &Value) -> Vec<PersonalMix> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    fn walk(v: &Value, out: &mut Vec<PersonalMix>, seen: &mut HashSet<String>, depth: u8) {
        if depth > 24 {
            return;
        }
        match v {
            Value::Array(arr) => {
                for item in arr {
                    walk(item, out, seen, depth + 1);
                }
            }
            Value::Object(map) => {
                if let Some(two_row) = map.get("musicTwoRowItemRenderer") {
                    if let Some(mix) = extract_two_row_mix(two_row)
                        && seen.insert(mix.playlist_id.clone())
                    {
                        out.push(mix);
                    }
                    return;
                }
                for val in map.values() {
                    walk(val, out, seen, depth + 1);
                }
            }
            _ => {}
        }
    }

    walk(data, &mut out, &mut seen, 0);
    out
}

pub fn parse_liked_playlists(data: &Value) -> Vec<Playlist> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    fn walk(v: &Value, out: &mut Vec<Playlist>, seen: &mut HashSet<String>, depth: u8) {
        if depth > 24 {
            return;
        }
        match v {
            Value::Array(arr) => {
                for item in arr {
                    walk(item, out, seen, depth + 1);
                }
            }
            Value::Object(map) => {
                if let Some(two_row) = map.get("musicTwoRowItemRenderer") {
                    let title = runs_text(&two_row["title"]);
                    let bid = two_row["navigationEndpoint"]["browseEndpoint"]["browseId"]
                        .as_str()
                        .unwrap_or_default();
                    let id = bid.strip_prefix("VL").unwrap_or(bid);
                    if !title.is_empty()
                        && !id.is_empty()
                        && id != "LM"
                        && !id.starts_with("RD")
                        && seen.insert(id.to_string())
                    {
                        let thumb = two_row["thumbnailRenderer"]["musicThumbnailRenderer"]
                            ["thumbnail"]["thumbnails"]
                            .as_array()
                            .and_then(|a| a.last())
                            .and_then(|t| t["url"].as_str())
                            .map(safe_thumb)
                            .unwrap_or_default();
                        out.push(Playlist {
                            id: id.to_string(),
                            title,
                            count: runs_text(&two_row["subtitle"]),
                            thumb,
                        });
                    }
                    return;
                }
                for val in map.values() {
                    walk(val, out, seen, depth + 1);
                }
            }
            _ => {}
        }
    }

    walk(data, &mut out, &mut seen, 0);
    out
}

fn item_music_video_type(item: &Value) -> &str {
    let paths = [
        &item["navigationEndpoint"]["watchEndpoint"]["watchEndpointMusicSupportedConfigs"]
            ["watchEndpointMusicConfig"]["musicVideoType"],
        &item["overlay"]["musicItemThumbnailOverlayRenderer"]["content"]["musicPlayButtonRenderer"]
            ["playNavigationEndpoint"]["watchEndpoint"]["watchEndpointMusicSupportedConfigs"]
            ["watchEndpointMusicConfig"]["musicVideoType"],
        &item["playlistItemData"]["watchEndpointMusicSupportedConfigs"]
            ["watchEndpointMusicConfig"]["musicVideoType"],
    ];
    for p in paths {
        if let Some(s) = p.as_str() {
            return s;
        }
    }
    ""
}

fn item_is_explicit(item: &Value) -> bool {
    item["badges"].as_array().into_iter().flatten().any(|b| {
        b["musicInlineBadgeRenderer"]["icon"]["iconType"]
            .as_str()
            .is_some_and(|s| s == "MUSIC_EXPLICIT_BADGE")
    })
}

pub fn parse_search_songs(data: &Value) -> Vec<Track> {
    // Collect (is_atv, is_explicit, Track)
    let mut scored: Vec<(bool, bool, Track)> = Vec::new();
    let mut seen = HashSet::new();

    fn walk(
        v: &Value,
        scored: &mut Vec<(bool, bool, Track)>,
        seen: &mut HashSet<String>,
        depth: u8,
    ) {
        if depth > 24 {
            return;
        }
        match v {
            Value::Array(arr) => {
                for item in arr {
                    walk(item, scored, seen, depth + 1);
                }
            }
            Value::Object(map) => {
                if let Some(row) = map.get("musicResponsiveListItemRenderer") {
                    let id = row["playlistItemData"]["videoId"]
                        .as_str()
                        .or_else(|| {
                            row["overlay"]["musicItemThumbnailOverlayRenderer"]["content"]
                                ["musicPlayButtonRenderer"]["playNavigationEndpoint"]
                                ["watchEndpoint"]["videoId"]
                                .as_str()
                        })
                        .or_else(|| {
                            row["flexColumns"][0]["musicResponsiveListItemFlexColumnRenderer"]
                                ["text"]["runs"][0]["navigationEndpoint"]["watchEndpoint"]
                                ["videoId"]
                                .as_str()
                        });
                    if let Some(id) = id
                        && valid_id(id)
                        && seen.insert(id.to_string())
                    {
                        let title = runs_text(
                            &row["flexColumns"][0]["musicResponsiveListItemFlexColumnRenderer"]
                                ["text"],
                        );
                        let author = row["flexColumns"][1]
                            ["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"]
                            .as_array()
                            .and_then(|runs| {
                                runs.iter().find_map(|r| {
                                    let t = r["text"].as_str()?.trim();
                                    if t.is_empty()
                                        || t == "•"
                                        || t == "·"
                                        || t.eq_ignore_ascii_case("song")
                                        || t.eq_ignore_ascii_case("песня")
                                        || t.eq_ignore_ascii_case("трек")
                                    {
                                        None
                                    } else {
                                        Some(t.to_string())
                                    }
                                })
                            })
                            .unwrap_or_default();
                        let vtype = item_music_video_type(row);
                        let is_atv = vtype == "MUSIC_VIDEO_TYPE_ATV";
                        let is_explicit = item_is_explicit(row);
                        if !title.is_empty() {
                            scored.push((
                                is_atv,
                                is_explicit,
                                Track {
                                    id: id.to_string(),
                                    title,
                                    author,
                                },
                            ));
                        }
                    }
                    return;
                }
                for val in map.values() {
                    walk(val, scored, seen, depth + 1);
                }
            }
            _ => {}
        }
    }

    walk(data, &mut scored, &mut seen, 0);
    // Stable sort: ATV first, then explicit first, preserving original relevance within ties.
    scored.sort_by_key(|(is_atv, is_explicit, _)| std::cmp::Reverse((*is_atv, *is_explicit)));
    scored.into_iter().map(|(_, _, t)| t).collect()
}

fn extract_menu_playlist_ids(menu: &Value) -> (Option<String>, Option<String>) {
    let mut radio = None;
    let mut shuffle = None;
    for item in menu["menuRenderer"]["items"].as_array().into_iter().flatten() {
        let nav = item
            .get("menuNavigationItemRenderer")
            .or_else(|| item.get("menuServiceItemRenderer"))
            .map(|r| &r["navigationEndpoint"]);
        let Some(nav) = nav else { continue };
        let pid = nav["watchPlaylistEndpoint"]["playlistId"]
            .as_str()
            .or_else(|| nav["watchEndpoint"]["playlistId"].as_str());
        let Some(pid) = pid else { continue };
        if pid.starts_with("RDEM") && radio.is_none() {
            radio = Some(pid.to_string());
        } else if pid.starts_with("RDAO") && shuffle.is_none() {
            shuffle = Some(pid.to_string());
        }
    }
    (radio, shuffle)
}

pub fn parse_artist_mixes(data: &Value) -> Option<ArtistMixes> {
    fn walk(v: &Value, depth: u8) -> Option<ArtistMixes> {
        if depth > 24 {
            return None;
        }
        match v {
            Value::Array(arr) => {
                for item in arr {
                    if let Some(found) = walk(item, depth + 1) {
                        return Some(found);
                    }
                }
                None
            }
            Value::Object(map) => {
                if let Some(row) = map.get("musicResponsiveListItemRenderer") {
                    let (radio, shuffle) = extract_menu_playlist_ids(&row["menu"]);
                    let browse_id = row["navigationEndpoint"]["browseEndpoint"]["browseId"]
                        .as_str()
                        .map(String::from);
                    if radio.is_some() || shuffle.is_some() {
                        let artist_name = runs_text(
                            &row["flexColumns"][0]["musicResponsiveListItemFlexColumnRenderer"]
                                ["text"],
                        );
                        return Some(ArtistMixes {
                            artist_name,
                            radio_playlist_id: radio,
                            shuffle_playlist_id: shuffle,
                            browse_id,
                        });
                    }
                }
                if let Some(card) = map.get("musicCardShelfRenderer") {
                    let (radio, shuffle) = extract_menu_playlist_ids(&card["menu"]);
                    if radio.is_some() || shuffle.is_some() {
                        let artist_name = runs_text(&card["title"]);
                        let browse_id = card["title"]["runs"][0]["navigationEndpoint"]
                            ["browseEndpoint"]["browseId"]
                            .as_str()
                            .map(String::from);
                        return Some(ArtistMixes {
                            artist_name,
                            radio_playlist_id: radio,
                            shuffle_playlist_id: shuffle,
                            browse_id,
                        });
                    }
                }
                for val in map.values() {
                    if let Some(found) = walk(val, depth + 1) {
                        return Some(found);
                    }
                }
                None
            }
            _ => None,
        }
    }
    walk(data, 0)
}

pub fn parse_search_album(data: &Value) -> Option<(String, String)> {
    fn find_olak(v: &Value, depth: u8) -> Option<String> {
        if depth > 14 {
            return None;
        }
        match v {
            Value::String(s) if s.starts_with("OLAK5uy_") => Some(s.clone()),
            Value::Array(arr) => arr.iter().find_map(|x| find_olak(x, depth + 1)),
            Value::Object(map) => map.values().find_map(|x| find_olak(x, depth + 1)),
            _ => None,
        }
    }
    fn walk(v: &Value, depth: u8) -> Option<(String, String)> {
        if depth > 24 {
            return None;
        }
        match v {
            Value::Array(arr) => arr.iter().find_map(|x| walk(x, depth + 1)),
            Value::Object(map) => {
                if let Some(row) = map.get("musicResponsiveListItemRenderer")
                    && let Some(pid) = find_olak(row, 0)
                {
                    let title = runs_text(
                        &row["flexColumns"][0]["musicResponsiveListItemFlexColumnRenderer"]["text"],
                    );
                    return Some((pid, title));
                }
                if let Some(two_row) = map.get("musicTwoRowItemRenderer")
                    && let Some(pid) = find_olak(two_row, 0)
                {
                    let title = runs_text(&two_row["title"]);
                    return Some((pid, title));
                }
                map.values().find_map(|x| walk(x, depth + 1))
            }
            _ => None,
        }
    }
    walk(data, 0)
}

pub fn parse_featured_playlists(data: &Value) -> Vec<PersonalMix> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    fn walk(v: &Value, out: &mut Vec<PersonalMix>, seen: &mut HashSet<String>, depth: u8) {
        if depth > 24 {
            return;
        }
        match v {
            Value::Array(arr) => {
                for item in arr {
                    walk(item, out, seen, depth + 1);
                }
            }
            Value::Object(map) => {
                if let Some(row) = map.get("musicResponsiveListItemRenderer") {
                    if let Some(pid) = extract_playlist_id_from_item(row)
                        && pid.starts_with("RDCLAK5uy_")
                        && seen.insert(pid.clone())
                    {
                        let title = runs_text(
                            &row["flexColumns"][0]["musicResponsiveListItemFlexColumnRenderer"]
                                ["text"],
                        );
                        let subtitle = runs_text(
                            &row["flexColumns"][1]["musicResponsiveListItemFlexColumnRenderer"]
                                ["text"],
                        );
                        if !title.is_empty() {
                            out.push(PersonalMix {
                                key: "featured".into(),
                                title,
                                subtitle,
                                playlist_id: pid,
                                mix_index: None,
                            });
                        }
                    }
                    return;
                }
                if let Some(two_row) = map.get("musicTwoRowItemRenderer") {
                    if let Some(mix) = extract_two_row_mix(two_row)
                        && mix.playlist_id.starts_with("RDCLAK5uy_")
                        && seen.insert(mix.playlist_id.clone())
                    {
                        out.push(PersonalMix {
                            key: "featured".into(),
                            ..mix
                        });
                    }
                    return;
                }
                for val in map.values() {
                    walk(val, out, seen, depth + 1);
                }
            }
            _ => {}
        }
    }

    walk(data, &mut out, &mut seen, 0);
    out
}

fn panel_video_to_track(renderer: &Value) -> Option<(bool, Track)> {
    let id = renderer["videoId"].as_str()?;
    if !valid_id(id) {
        return None;
    }
    let title = runs_text(&renderer["title"]);
    if title.is_empty() {
        return None;
    }
    let author = renderer["shortBylineText"]["runs"]
        .as_array()
        .and_then(|runs| {
            runs.iter().find_map(|r| {
                let t = r["text"].as_str()?.trim();
                (!t.is_empty() && t != "•" && t != "·").then(|| t.to_string())
            })
        })
        .or_else(|| {
            let s = runs_text(&renderer["longBylineText"]);
            (!s.is_empty()).then_some(s)
        })
        .unwrap_or_default();
    let vtype = renderer["navigationEndpoint"]["watchEndpoint"]
        ["watchEndpointMusicSupportedConfigs"]["watchEndpointMusicConfig"]["musicVideoType"]
        .as_str()
        .unwrap_or_default();
    let is_atv = vtype == "MUSIC_VIDEO_TYPE_ATV";
    Some((
        is_atv,
        Track {
            id: id.to_string(),
            title,
            author,
        },
    ))
}

pub fn parse_next_radio(data: &Value, fallback_playlist_id: &str) -> RadioPage {
    let mut page = RadioPage {
        playlist_id: fallback_playlist_id.to_string(),
        ..Default::default()
    };
    let mut seen_tracks = HashSet::new();
    let mut seen_chips = HashSet::new();

    fn walk(
        v: &Value,
        page: &mut RadioPage,
        seen_tracks: &mut HashSet<String>,
        seen_chips: &mut HashSet<String>,
        depth: u8,
    ) {
        if depth > 28 {
            return;
        }
        match v {
            Value::Array(arr) => {
                for item in arr {
                    walk(item, page, seen_tracks, seen_chips, depth + 1);
                }
            }
            Value::Object(map) => {
                if let Some(panel) = map.get("playlistPanelRenderer") {
                    if let Some(pid) = panel["playlistId"].as_str().filter(|s| !s.is_empty()) {
                        page.playlist_id = pid.to_string();
                    }
                    // Extract continuation token
                    if page.continuation.is_empty() {
                        for c in panel["continuations"].as_array().into_iter().flatten() {
                            if let Some(tok) = c["nextRadioContinuationData"]["continuation"]
                                .as_str()
                                .or_else(|| c["nextContinuationData"]["continuation"].as_str())
                                .filter(|s| !s.is_empty())
                            {
                                page.continuation = tok.to_string();
                                break;
                            }
                        }
                    }
                    for item in panel["contents"].as_array().into_iter().flatten() {
                        if let Some(wrapper) = item.get("playlistPanelVideoWrapperRenderer") {
                            let primary = wrapper["primaryRenderer"]
                                .get("playlistPanelVideoRenderer")
                                .and_then(panel_video_to_track);
                            let counterpart = wrapper["counterpart"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .find_map(|c| {
                                    c["counterpartRenderer"]
                                        .get("playlistPanelVideoRenderer")
                                        .and_then(panel_video_to_track)
                                });
                            // Prioritize MUSIC_VIDEO_TYPE_ATV over UGC/OMV!
                            let chosen = match (primary, counterpart) {
                                (Some((true, t)), _) => Some(t),
                                (Some((false, _)), Some((true, atv))) => Some(atv),
                                (Some((_, t)), _) => Some(t),
                                (None, Some((_, t))) => Some(t),
                                (None, None) => None,
                            };
                            if let Some(track) = chosen
                                && seen_tracks.insert(track.id.clone())
                            {
                                page.tracks.push(track);
                            }
                        } else if let Some(vid) = item.get("playlistPanelVideoRenderer")
                            && let Some((_, track)) = panel_video_to_track(vid)
                            && seen_tracks.insert(track.id.clone())
                        {
                            page.tracks.push(track);
                        }
                    }
                    // Also check for continuation inside playlistPanelRenderer
                    return;
                }
                if let Some(cont_panel) = map.get("playlistPanelContinuation") {
                    if page.continuation.is_empty() {
                        for c in cont_panel["continuations"].as_array().into_iter().flatten() {
                            if let Some(tok) = c["nextRadioContinuationData"]["continuation"]
                                .as_str()
                                .or_else(|| c["nextContinuationData"]["continuation"].as_str())
                                .filter(|s| !s.is_empty())
                            {
                                page.continuation = tok.to_string();
                                break;
                            }
                        }
                    }
                    for item in cont_panel["contents"].as_array().into_iter().flatten() {
                        if let Some(wrapper) = item.get("playlistPanelVideoWrapperRenderer") {
                            let primary = wrapper["primaryRenderer"]
                                .get("playlistPanelVideoRenderer")
                                .and_then(panel_video_to_track);
                            let counterpart = wrapper["counterpart"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .find_map(|c| {
                                    c["counterpartRenderer"]
                                        .get("playlistPanelVideoRenderer")
                                        .and_then(panel_video_to_track)
                                });
                            let chosen = match (primary, counterpart) {
                                (Some((true, t)), _) => Some(t),
                                (Some((false, _)), Some((true, atv))) => Some(atv),
                                (Some((_, t)), _) => Some(t),
                                (None, Some((_, t))) => Some(t),
                                (None, None) => None,
                            };
                            if let Some(track) = chosen
                                && seen_tracks.insert(track.id.clone())
                            {
                                page.tracks.push(track);
                            }
                        } else if let Some(vid) = item.get("playlistPanelVideoRenderer")
                            && let Some((_, track)) = panel_video_to_track(vid)
                            && seen_tracks.insert(track.id.clone())
                        {
                            page.tracks.push(track);
                        }
                    }
                    return;
                }
                if let Some(chip) = map.get("chipCloudChipRenderer") {
                    let label = runs_text(&chip["text"]);
                    let fetch_ep = &chip["navigationEndpoint"]["queueUpdateCommand"]
                        ["fetchContentsCommand"];
                    let watch = fetch_ep
                        .get("watchEndpoint")
                        .or_else(|| fetch_ep.get("watchPlaylistEndpoint"));
                    if let Some(watch) = watch {
                        let pid = watch["playlistId"].as_str().unwrap_or_default().to_string();
                        let params = watch["params"].as_str().unwrap_or_default().to_string();
                        if !label.is_empty() && !pid.is_empty() {
                            let dedup_key = format!("{label}:{pid}:{params}");
                            if seen_chips.insert(dedup_key) {
                                let preset = normalize_tuner_preset(&label).to_string();
                                let selected = chip["isSelected"] == true;
                                page.chips.push(TunerChip {
                                    preset,
                                    label,
                                    playlist_id: pid,
                                    params,
                                    selected,
                                });
                            }
                        }
                    }
                    return;
                }
                for val in map.values() {
                    walk(val, page, seen_tracks, seen_chips, depth + 1);
                }
            }
            _ => {}
        }
    }

    walk(data, &mut page, &mut seen_tracks, &mut seen_chips, 0);
    page
}

// ---------------------------------------------------------------------------
// Home continuation helpers
// ---------------------------------------------------------------------------

pub(crate) fn extract_home_continuation(data: &Value) -> Option<String> {
    fn walk(v: &Value, depth: u8) -> Option<String> {
        if depth > 28 {
            return None;
        }
        match v {
            Value::Object(map) => {
                if let Some(token) = map
                    .get("nextContinuationData")
                    .and_then(|n| n.get("continuation"))
                    .and_then(Value::as_str)
                    && !token.trim().is_empty()
                {
                    return Some(token.trim().to_string());
                }
                for val in map.values() {
                    if let Some(found) = walk(val, depth + 1) {
                        return Some(found);
                    }
                }
                None
            }
            Value::Array(arr) => {
                for item in arr {
                    if let Some(found) = walk(item, depth + 1) {
                        return Some(found);
                    }
                }
                None
            }
            _ => None,
        }
    }
    walk(data, 0)
}

pub(crate) fn merge_home_catalog(dst: &mut HomeCatalog, src: HomeCatalog) {
    if src.logged_out {
        dst.logged_out = true;
    }
    let mut seen_mix: HashSet<String> = dst.mixes.iter().map(|m| m.playlist_id.clone()).collect();
    for m in src.mixes {
        if seen_mix.insert(m.playlist_id.clone()) {
            dst.mixes.push(m);
        }
    }
    dst.mixes.sort_by_key(|m| match m.key.as_str() {
        "supermix" => (0u8, 0u8),
        "discover" => (1, 0),
        "new_releases" => (2, 0),
        "replay" => (3, 0),
        "my_mix" => (4, m.mix_index.unwrap_or(9)),
        _ => (9, 0),
    });

    let mut seen_mood: HashSet<String> = dst.moods.iter().map(|m| m.key.clone()).collect();
    for m in src.moods {
        if seen_mood.insert(m.key.clone()) {
            dst.moods.push(m);
        }
    }

    let mut seen_seasonal: HashSet<String> = dst
        .seasonal
        .iter()
        .map(|s| s.title.to_lowercase())
        .collect();
    for s in src.seasonal {
        if !s.playlists.is_empty() && seen_seasonal.insert(s.title.to_lowercase()) {
            dst.seasonal.push(s);
        }
    }

    let mut seen_editorial: HashSet<String> =
        dst.editorial.iter().map(|e| e.playlist_id.clone()).collect();
    for e in src.editorial {
        if seen_editorial.insert(e.playlist_id.clone()) {
            dst.editorial.push(e);
        }
    }
}

// ---------------------------------------------------------------------------
// Network calls (WEB_REMIX)
// ---------------------------------------------------------------------------

pub async fn fetch_home(
    client: &Client,
    headers: HeaderMap,
    params: Option<&str>,
) -> Result<HomeCatalog, String> {
    let mut body = json!({
        "context": {"client": web_remix()},
        "browseId": "FEmusic_home"
    });
    if let Some(p) = params.filter(|s| !s.is_empty()) {
        body["params"] = p.into();
    }
    let data = post_music(client, "browse", &body, headers.clone()).await?;
    let mut catalog = parse_home(&data);
    if catalog.logged_out {
        return Ok(catalog);
    }
    let max_pages: usize = if params.is_some_and(|s| !s.is_empty()) {
        3
    } else {
        5
    };
    let mut next_token = extract_home_continuation(&data);
    let mut visited = HashSet::new();
    let mut page = 1usize;
    while page < max_pages {
        let Some(token) = next_token.take() else {
            break;
        };
        if !visited.insert(token.clone()) {
            break;
        }
        let cont_body = json!({
            "context": {"client": web_remix()},
            "continuation": token
        });
        match post_music(client, "browse", &cont_body, headers.clone()).await {
            Ok(page_data) => {
                next_token = extract_home_continuation(&page_data);
                let parsed = parse_home(&page_data);
                let logged_out = parsed.logged_out;
                merge_home_catalog(&mut catalog, parsed);
                page += 1;
                if logged_out {
                    break;
                }
            }
            Err(err) => {
                log::debug!("YouTube Music: остановка пагинации FEmusic_home на стр. {}: {err}", page + 1);
                break;
            }
        }
    }
    Ok(catalog)
}

pub async fn fetch_moods_and_genres(
    client: &Client,
    headers: HeaderMap,
) -> Result<(Vec<MoodChip>, Vec<SeasonalShelf>), String> {
    let body = json!({
        "context": {"client": web_remix()},
        "browseId": "FEmusic_moods_and_genres"
    });
    let data = post_music(client, "browse", &body, headers).await?;
    Ok(parse_moods_and_genres(&data))
}

pub async fn fetch_mood_category(
    client: &Client,
    params: &str,
    headers: HeaderMap,
) -> Result<Vec<PersonalMix>, String> {
    let body = json!({
        "context": {"client": web_remix()},
        "browseId": "FEmusic_moods_and_genres_category",
        "params": params
    });
    let data = post_music(client, "browse", &body, headers).await?;
    Ok(parse_mood_category(&data))
}

pub async fn fetch_liked_playlists(
    client: &Client,
    headers: HeaderMap,
) -> Result<Vec<Playlist>, String> {
    let body = json!({
        "context": {"client": web_remix()},
        "browseId": "FEmusic_liked_playlists"
    });
    let data = post_music(client, "browse", &body, headers).await?;
    Ok(parse_liked_playlists(&data))
}

pub async fn search_songs(
    client: &Client,
    query: &str,
    headers: HeaderMap,
) -> Result<Vec<Track>, String> {
    let body = json!({
        "context": {"client": web_remix()},
        "query": query,
        "params": PARAMS_SONGS
    });
    let data = post_music(client, "search", &body, headers).await?;
    Ok(parse_search_songs(&data))
}

pub async fn search_artist_mixes(
    client: &Client,
    query: &str,
    headers: HeaderMap,
) -> Result<Option<ArtistMixes>, String> {
    let body = json!({
        "context": {"client": web_remix()},
        "query": query,
        "params": PARAMS_ARTISTS
    });
    let data = post_music(client, "search", &body, headers).await?;
    Ok(parse_artist_mixes(&data))
}

pub async fn search_album(
    client: &Client,
    query: &str,
    headers: HeaderMap,
) -> Result<Option<(String, String)>, String> {
    let body = json!({
        "context": {"client": web_remix()},
        "query": query,
        "params": PARAMS_ALBUMS
    });
    let data = post_music(client, "search", &body, headers).await?;
    Ok(parse_search_album(&data))
}

pub async fn search_featured_playlists(
    client: &Client,
    query: &str,
    headers: HeaderMap,
) -> Result<Vec<PersonalMix>, String> {
    let body = json!({
        "context": {"client": web_remix()},
        "query": query,
        "params": PARAMS_FEATURED_PLAYLISTS
    });
    let data = post_music(client, "search", &body, headers).await?;
    Ok(parse_featured_playlists(&data))
}

pub async fn search_community_playlists(
    client: &Client,
    query: &str,
    headers: HeaderMap,
) -> Result<Vec<PersonalMix>, String> {
    let body = json!({
        "context": {"client": web_remix()},
        "query": query,
        "params": PARAMS_COMMUNITY_PLAYLISTS
    });
    let data = post_music(client, "search", &body, headers).await?;
    Ok(parse_featured_playlists(&data))
}

pub fn rank_seasonal_playlists(playlists: Vec<PersonalMix>, query: &str) -> Vec<PersonalMix> {
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for pl in playlists {
        if pl.playlist_id.is_empty() || !seen.insert(pl.playlist_id.clone()) {
            continue;
        }
        unique.push(pl);
    }
    let words: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .map(|w| w.to_lowercase())
        .filter(|w| w.chars().count() >= 3)
        .collect();
    let spam_terms = [
        "2027",
        "концерт",
        "клипы",
        "ремикс",
        "хиты 2026",
        "сборник 2026",
        "слушать онлайн",
        "без рекламы",
    ];

    let mut scored: Vec<(i32, usize, PersonalMix)> = unique
        .into_iter()
        .enumerate()
        .map(|(idx, pl)| {
            let title_low = pl.title.to_lowercase();
            let sub_low = pl.subtitle.to_lowercase();
            let mut score = 0i32;
            for w in &words {
                if title_low.contains(w.as_str()) {
                    score += 30;
                } else if sub_low.contains(w.as_str()) {
                    score += 10;
                }
            }
            let title_len = pl.title.chars().count();
            if title_len <= 45 {
                score += 15;
            } else if title_len > 75 {
                score -= 40;
            }
            for spam in spam_terms {
                if title_low.contains(spam) {
                    score -= 50;
                }
            }
            if pl.playlist_id.starts_with("RDCLAK") {
                score += 10;
            }
            (score, idx, pl)
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, pl)| pl).collect()
}

pub async fn next_radio(
    client: &Client,
    playlist_id: &str,
    video_id: Option<&str>,
    params: Option<&str>,
    continuation: Option<&str>,
    headers: HeaderMap,
) -> Result<RadioPage, String> {
    let mut body = json!({
        "context": {"client": web_remix()},
        "isAudioOnly": true,
        "enablePersistentPlaylistPanel": true,
        "tunerSettingValue": "AUTOMIX_SETTING_NORMAL"
    });
    if let Some(cont) = continuation.filter(|s| !s.is_empty()) {
        body["continuation"] = cont.into();
    } else {
        if !playlist_id.is_empty() {
            body["playlistId"] = playlist_id.into();
        }
        if let Some(vid) = video_id.filter(|s| valid_id(s)) {
            body["videoId"] = vid.into();
        }
        if let Some(p) = params.filter(|s| !s.is_empty()) {
            body["params"] = p.into();
        }
    }
    let data = post_music(client, "next", &body, headers).await?;
    Ok(parse_next_radio(&data, playlist_id))
}

// ---------------------------------------------------------------------------
// Tier B multi-seed fallback (when no cookies or cookies_expired)
// ---------------------------------------------------------------------------

pub fn select_tier_b_seeds(liked: &[Track]) -> Vec<String> {
    if liked.is_empty() {
        return Vec::new();
    }
    let rand_bytes = random::<8>().unwrap_or([1, 2, 3, 4, 5, 6, 7, 8]);
    let r1 = u32::from_le_bytes([rand_bytes[0], rand_bytes[1], rand_bytes[2], rand_bytes[3]]) as usize;
    let r2 = u32::from_le_bytes([rand_bytes[4], rand_bytes[5], rand_bytes[6], rand_bytes[7]]) as usize;

    let recent_pool = liked.len().min(20);
    let idx1 = r1 % recent_pool;
    let mut seeds = vec![liked[idx1].id.clone()];
    if liked.len() > 1 {
        let mut idx2 = r2 % liked.len();
        if idx2 == idx1 {
            idx2 = (idx2 + 1) % liked.len();
        }
        seeds.push(liked[idx2].id.clone());
    }
    seeds
}

pub fn interleave_tracks(lists: Vec<Vec<Track>>, exclude_ids: &HashSet<String>) -> Vec<Track> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let max_len = lists.iter().map(Vec::len).max().unwrap_or(0);
    for i in 0..max_len {
        for list in &lists {
            if let Some(track) = list.get(i)
                && !exclude_ids.contains(&track.id)
                && seen.insert(track.id.clone())
            {
                out.push(track.clone());
            }
        }
    }
    out
}

pub async fn fetch_tier_b_radio(
    client: &Client,
    liked: &[Track],
    discover: bool,
    liked_ids: &HashSet<String>,
) -> Result<RadioPage, String> {
    let seeds = select_tier_b_seeds(liked);
    if seeds.is_empty() {
        return Err("Нет сохранённых лайков для локального подбора".into());
    }
    let mut lists = Vec::new();
    let mut last_chips = Vec::new();
    let mut last_cont = String::new();
    let mut last_pid = String::new();
    for seed in &seeds {
        let pid = if discover {
            format!("RDATiX{seed}")
        } else {
            format!("RDAMVM{seed}")
        };
        let mut page = next_radio(client, &pid, Some(seed), None, None, HeaderMap::new()).await;
        if discover && page.as_ref().map_or(true, |p| p.tracks.is_empty()) {
            let fallback_pid = format!("RDAMVM{seed}");
            page = next_radio(client, &fallback_pid, Some(seed), None, None, HeaderMap::new()).await;
        }
        if let Ok(p) = page
            && !p.tracks.is_empty()
        {
            if last_chips.is_empty() {
                last_chips = p.chips;
            }
            if last_cont.is_empty() {
                last_cont = p.continuation;
                last_pid = p.playlist_id;
            }
            lists.push(p.tracks);
        }
    }
    let empty_exclude = HashSet::new();
    let exclude = if discover { liked_ids } else { &empty_exclude };
    let tracks = interleave_tracks(lists, exclude);
    if tracks.is_empty() {
        return Err("YouTube Music не вернул треки для микса".into());
    }
    Ok(RadioPage {
        tracks,
        continuation: last_cont,
        chips: last_chips,
        playlist_id: last_pid,
    })
}

// ---------------------------------------------------------------------------
// Delayed scrobbler helpers (videostatsPlaybackUrl / videostatsWatchtimeUrl)
// ---------------------------------------------------------------------------

const CPN_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn generate_cpn() -> String {
    let bytes = random::<16>().unwrap_or([0; 16]);
    bytes
        .iter()
        .map(|&b| CPN_ALPHABET[(b as usize) & 63] as char)
        .collect()
}

pub(crate) fn valid_scrobble_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty() {
        return None;
    }
    let host = url.host_str()?;
    if !matches!(host, "s.youtube.com" | "music.youtube.com" | "www.youtube.com") {
        return None;
    }
    if !url.path().starts_with("/api/stats/") {
        return None;
    }
    Some(url)
}

pub async fn scrobble_playback(
    client: &Client,
    playback_url: &str,
    cpn: &str,
    headers: HeaderMap,
) -> Result<(), String> {
    let mut url = valid_scrobble_url(playback_url).ok_or("Недопустимый URL scrobble playback")?;
    url.query_pairs_mut()
        .append_pair("ver", "2")
        .append_pair("c", "WEB_REMIX")
        .append_pair("cpn", cpn);
    let _ = client
        .get(url)
        .headers(headers)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|_| "Не удалось отправить playback scrobble")?;
    Ok(())
}

pub async fn scrobble_watchtime(
    client: &Client,
    watchtime_url: &str,
    cpn: &str,
    elapsed_sec: f64,
    duration_sec: f64,
    headers: HeaderMap,
) -> Result<(), String> {
    let mut url = valid_scrobble_url(watchtime_url).ok_or("Недопустимый URL scrobble watchtime")?;
    let et = format!("{:.3}", elapsed_sec.max(0.0));
    let len = format!("{:.3}", duration_sec.max(elapsed_sec).max(0.0));
    url.query_pairs_mut()
        .append_pair("ver", "2")
        .append_pair("c", "WEB_REMIX")
        .append_pair("cpn", cpn)
        .append_pair("st", "0")
        .append_pair("et", &et)
        .append_pair("cmt", &et)
        .append_pair("len", &len)
        .append_pair("state", "playing");
    let _ = client
        .get(url)
        .headers(headers)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|_| "Не удалось отправить watchtime scrobble")?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Helper to merge mood chips from home + moods_and_genres
// ---------------------------------------------------------------------------

pub fn merge_mood_chips(primary: Vec<MoodChip>, extra: Vec<MoodChip>) -> Vec<MoodChip> {
    let mut map: HashMap<String, MoodChip> = HashMap::new();
    let mut order = Vec::new();
    for m in primary.into_iter().chain(extra) {
        if !map.contains_key(&m.key) {
            order.push(m.key.clone());
            map.insert(m.key.clone(), m);
        } else if let Some(existing) = map.get_mut(&m.key) {
            if existing.params.is_empty() && !m.params.is_empty() {
                existing.params = m.params;
                existing.browse_id = m.browse_id;
            }
            if existing.mixes.is_empty() && !m.mixes.is_empty() {
                existing.mixes = m.mixes;
            }
        }
    }
    order.into_iter().filter_map(|k| map.remove(&k)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_home_personal_mixes_mood_chips_and_seasonal_shelf() {
        let data = json!({
            "responseContext": {
                "mainAppWebResponseContext": { "loggedOut": false }
            },
            "contents": {
                "singleColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "header": {
                                        "chipCloudRenderer": {
                                            "chips": [
                                                {
                                                    "chipCloudChipRenderer": {
                                                        "text": {"runs": [{"text": "Энергия"}]},
                                                        "navigationEndpoint": {
                                                            "browseEndpoint": {
                                                                "browseId": "FEmusic_home",
                                                                "params": "ggMPOg1uX1JOQWZFeDByc2Jm"
                                                            }
                                                        }
                                                    }
                                                },
                                                {
                                                    "chipCloudChipRenderer": {
                                                        "text": {"runs": [{"text": "Workout"}]},
                                                        "navigationEndpoint": {
                                                            "browseEndpoint": {
                                                                "browseId": "FEmusic_home",
                                                                "params": "ggMPOg1uX0UzWGxlRE5jMDVk"
                                                            }
                                                        }
                                                    }
                                                }
                                            ]
                                        }
                                    },
                                    "contents": [
                                        {
                                            "musicCarouselShelfRenderer": {
                                                "header": {
                                                    "musicCarouselShelfBasicHeaderRenderer": {
                                                        "title": {"runs": [{"text": "Миксы для вас"}]}
                                                    }
                                                },
                                                "contents": [
                                                    {
                                                        "musicTwoRowItemRenderer": {
                                                            "title": {"runs": [{"text": "Мой супермикс"}]},
                                                            "subtitle": {"runs": [{"text": "Daft Punk, Justice"}]},
                                                            "navigationEndpoint": {
                                                                "watchPlaylistEndpoint": {
                                                                    "playlistId": "RDTMAK5uy_kset8DisdE7LSD4TNjEVvrKRTmG7a56sY"
                                                                }
                                                            }
                                                        }
                                                    },
                                                    {
                                                        "musicTwoRowItemRenderer": {
                                                            "title": {"runs": [{"text": "Мой микс 3"}]},
                                                            "subtitle": {"runs": [{"text": "Земфира, Сплин"}]},
                                                            "navigationEndpoint": {
                                                                "watchPlaylistEndpoint": {
                                                                    "playlistId": "RDTMAK5uy_mix3"
                                                                }
                                                            }
                                                        }
                                                    },
                                                    {
                                                        "musicTwoRowItemRenderer": {
                                                            "title": {"runs": [{"text": "Рекомендации для вас"}]},
                                                            "subtitle": {"runs": [{"text": "Новые треки"}]},
                                                            "navigationEndpoint": {
                                                                "watchPlaylistEndpoint": {
                                                                    "playlistId": "RDTMAK5uy_discover"
                                                                }
                                                            }
                                                        }
                                                    }
                                                ]
                                            }
                                        },
                                        {
                                            "musicCarouselShelfRenderer": {
                                                "header": {
                                                    "musicCarouselShelfBasicHeaderRenderer": {
                                                        "title": {"runs": [{"text": "New Year's Eve celebrations"}]}
                                                    }
                                                },
                                                "contents": [
                                                    {
                                                        "musicTwoRowItemRenderer": {
                                                            "title": {"runs": [{"text": "NYE Party Hits"}]},
                                                            "subtitle": {"runs": [{"text": "Плейлист"}]},
                                                            "navigationEndpoint": {
                                                                "watchPlaylistEndpoint": {
                                                                    "playlistId": "RDCLAK5uy_nye"
                                                                }
                                                            }
                                                        }
                                                    }
                                                ]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }]
                }
            }
        });

        let home = parse_home(&data);
        assert!(!home.logged_out);
        assert_eq!(home.mixes.len(), 3);
        assert_eq!(home.mixes[0].key, "supermix");
        assert_eq!(home.mixes[1].key, "discover");
        assert_eq!(home.mixes[2].key, "my_mix");
        assert_eq!(home.mixes[2].mix_index, Some(3));
        assert_eq!(home.mixes[2].subtitle, "Земфира, Сплин");

        assert_eq!(home.moods.len(), 2);
        assert_eq!(home.moods[0].key, "energy");
        assert_eq!(home.moods[1].key, "workout");

        assert_eq!(home.seasonal.len(), 1);
        assert_eq!(home.seasonal[0].title, "New Year's Eve celebrations");
        assert_eq!(home.seasonal[0].playlists[0].playlist_id, "RDCLAK5uy_nye");
    }

    #[test]
    fn parses_next_radio_prefers_atv_over_ugc_and_extracts_tuner_chips() {
        let data = json!({
            "contents": {
                "singleColumnMusicWatchNextResultsRenderer": {
                    "tabbedRenderer": {
                        "watchNextTabbedResultsRenderer": {
                            "tabs": [{
                                "tabRenderer": {
                                    "content": {
                                        "musicQueueRenderer": {
                                            "header": {
                                                "chipCloudRenderer": {
                                                    "chips": [
                                                        {
                                                            "chipCloudChipRenderer": {
                                                                "text": {"runs": [{"text": "Знакомые"}]},
                                                                "isSelected": false,
                                                                "navigationEndpoint": {
                                                                    "queueUpdateCommand": {
                                                                        "fetchContentsCommand": {
                                                                            "watchEndpoint": {
                                                                                "playlistId": "RDTMAK5uy_fam",
                                                                                "params": "p_fam"
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        },
                                                        {
                                                            "chipCloudChipRenderer": {
                                                                "text": {"runs": [{"text": "Рок"}]},
                                                                "isSelected": true,
                                                                "navigationEndpoint": {
                                                                    "queueUpdateCommand": {
                                                                        "fetchContentsCommand": {
                                                                            "watchEndpoint": {
                                                                                "playlistId": "RDTMAK5uy_rock",
                                                                                "params": "p_rock"
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    ]
                                                }
                                            },
                                            "content": {
                                                "playlistPanelRenderer": {
                                                    "playlistId": "RDTMAK5uy_super",
                                                    "continuations": [{
                                                        "nextRadioContinuationData": {
                                                            "continuation": "CONT_TOKEN_123"
                                                        }
                                                    }],
                                                    "contents": [
                                                        {
                                                            "playlistPanelVideoWrapperRenderer": {
                                                                "primaryRenderer": {
                                                                    "playlistPanelVideoRenderer": {
                                                                        "videoId": "ugc12345678",
                                                                        "title": {"runs": [{"text": "Track (Video)"}]},
                                                                        "shortBylineText": {"runs": [{"text": "Artist"}]},
                                                                        "navigationEndpoint": {
                                                                            "watchEndpoint": {
                                                                                "watchEndpointMusicSupportedConfigs": {
                                                                                    "watchEndpointMusicConfig": {
                                                                                        "musicVideoType": "MUSIC_VIDEO_TYPE_UGC"
                                                                                    }
                                                                                }
                                                                            }
                                                                        }
                                                                    }
                                                                },
                                                                "counterpart": [{
                                                                    "counterpartRenderer": {
                                                                        "playlistPanelVideoRenderer": {
                                                                            "videoId": "atv12345678",
                                                                            "title": {"runs": [{"text": "Track"}]},
                                                                            "shortBylineText": {"runs": [{"text": "Artist"}]},
                                                                            "navigationEndpoint": {
                                                                                "watchEndpoint": {
                                                                                    "watchEndpointMusicSupportedConfigs": {
                                                                                        "watchEndpointMusicConfig": {
                                                                                            "musicVideoType": "MUSIC_VIDEO_TYPE_ATV"
                                                                                        }
                                                                                    }
                                                                                }
                                                                            }
                                                                        }
                                                                    }
                                                                }]
                                                            }
                                                        }
                                                    ]
                                                }
                                            }
                                        }
                                    }
                                }
                            }]
                        }
                    }
                }
            }
        });

        let page = parse_next_radio(&data, "fallback");
        assert_eq!(page.playlist_id, "RDTMAK5uy_super");
        assert_eq!(page.continuation, "CONT_TOKEN_123");
        assert_eq!(page.tracks.len(), 1);
        assert_eq!(page.tracks[0].id, "atv12345678");
        assert_eq!(page.chips.len(), 2);
        assert_eq!(page.chips[0].preset, "familiar");
        assert_eq!(page.chips[0].playlist_id, "RDTMAK5uy_fam");
        assert_eq!(page.chips[1].preset, "genre");
        assert_eq!(page.chips[1].label, "Рок");
        assert!(page.chips[1].selected);
    }

    #[test]
    fn parses_search_songs_prioritizing_atv_and_explicit() {
        let data = json!({
            "contents": [
                {
                    "musicResponsiveListItemRenderer": {
                        "playlistItemData": {"videoId": "omv12345678"},
                        "flexColumns": [
                            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Song OMV"}]}}},
                            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Artist"}]}}}
                        ]
                    }
                },
                {
                    "musicResponsiveListItemRenderer": {
                        "playlistItemData": {"videoId": "atv_clean12"},
                        "navigationEndpoint": {
                            "watchEndpoint": {
                                "watchEndpointMusicSupportedConfigs": {
                                    "watchEndpointMusicConfig": {"musicVideoType": "MUSIC_VIDEO_TYPE_ATV"}
                                }
                            }
                        },
                        "flexColumns": [
                            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Song Clean"}]}}},
                            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Artist"}]}}}
                        ]
                    }
                },
                {
                    "musicResponsiveListItemRenderer": {
                        "playlistItemData": {"videoId": "atv_expl123"},
                        "badges": [{"musicInlineBadgeRenderer": {"icon": {"iconType": "MUSIC_EXPLICIT_BADGE"}}}],
                        "navigationEndpoint": {
                            "watchEndpoint": {
                                "watchEndpointMusicSupportedConfigs": {
                                    "watchEndpointMusicConfig": {"musicVideoType": "MUSIC_VIDEO_TYPE_ATV"}
                                }
                            }
                        },
                        "flexColumns": [
                            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Song Explicit"}]}}},
                            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Artist"}]}}}
                        ]
                    }
                }
            ]
        });
        let tracks = parse_search_songs(&data);
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].id, "atv_expl123");
        assert_eq!(tracks[1].id, "atv_clean12");
        assert_eq!(tracks[2].id, "omv12345678");
    }

    #[test]
    fn parses_artist_mixes_and_album_and_featured_playlists() {
        let artist_data = json!({
            "contents": [{
                "musicResponsiveListItemRenderer": {
                    "flexColumns": [
                        {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Daft Punk"}]}}}
                    ],
                    "navigationEndpoint": {"browseEndpoint": {"browseId": "UC_daft"}},
                    "menu": {
                        "menuRenderer": {
                            "items": [
                                {"menuNavigationItemRenderer": {"navigationEndpoint": {"watchPlaylistEndpoint": {"playlistId": "RDEM12345"}}}},
                                {"menuNavigationItemRenderer": {"navigationEndpoint": {"watchPlaylistEndpoint": {"playlistId": "RDAO67890"}}}}
                            ]
                        }
                    }
                }
            }]
        });
        let am = parse_artist_mixes(&artist_data).unwrap();
        assert_eq!(am.artist_name, "Daft Punk");
        assert_eq!(am.radio_playlist_id.as_deref(), Some("RDEM12345"));
        assert_eq!(am.shuffle_playlist_id.as_deref(), Some("RDAO67890"));

        let album_data = json!({
            "contents": [{
                "musicResponsiveListItemRenderer": {
                    "flexColumns": [
                        {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Discovery"}]}}}
                    ],
                    "overlay": {
                        "musicItemThumbnailOverlayRenderer": {
                            "content": {
                                "musicPlayButtonRenderer": {
                                    "playNavigationEndpoint": {
                                        "watchPlaylistEndpoint": {"playlistId": "OLAK5uy_disc"}
                                    }
                                }
                            }
                        }
                    }
                }
            }]
        });
        let album = parse_search_album(&album_data).unwrap();
        assert_eq!(album, ("OLAK5uy_disc".into(), "Discovery".into()));
    }

    #[test]
    fn tier_b_seed_selection_interleaving_and_catalog_cache_roundtrip() {
        let liked: Vec<Track> = (0..30)
            .map(|i| Track {
                id: format!("trk{i:08}"),
                title: format!("Track {i}"),
                author: "A".into(),
            })
            .collect();
        let seeds = select_tier_b_seeds(&liked);
        assert_eq!(seeds.len(), 2);
        assert_ne!(seeds[0], seeds[1]);

        let exclude = HashSet::from(["trk00000001".to_string()]);
        let interleaved = interleave_tracks(
            vec![
                vec![Track::from_id("trk00000001".into()), Track::from_id("trk00000002".into())],
                vec![Track::from_id("trk00000003".into()), Track::from_id("trk00000002".into())],
            ],
            &exclude,
        );
        let ids: Vec<_> = interleaved.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["trk00000003", "trk00000002"]);

        let path = std::env::temp_dir().join(format!(
            "ytm-cat-test-{}.json.gz",
            hex::encode(random::<4>().unwrap())
        ));
        let cache = CatalogCache {
            fetched_at_unix: (now() / 1000) as u64,
            authed: true,
            cookies_expired: false,
            mixes: vec![PersonalMix {
                key: "supermix".into(),
                title: "Мой супермикс".into(),
                subtitle: "Artist A".into(),
                playlist_id: SUPERMIX_PLAYLIST_ID.into(),
                mix_index: None,
            }],
            ..Default::default()
        };
        save_catalog_cache(&path, &cache);
        let loaded = load_catalog_cache(&path).unwrap();
        assert_eq!(loaded, cache);
        remove_catalog_cache(&path);
        assert!(load_catalog_cache(&path).is_none());
    }

    #[test]
    fn scrobble_cpn_and_url_validation() {
        let cpn = generate_cpn();
        assert_eq!(cpn.len(), 16);
        assert!(valid_scrobble_url("https://s.youtube.com/api/stats/playback?ns=yt").is_some());
        assert!(valid_scrobble_url("https://evil.example.com/api/stats/playback").is_none());
        assert!(valid_scrobble_url("http://s.youtube.com/api/stats/playback").is_none());
    }

    #[test]
    fn home_continuation_extraction_and_merge() {
        let page1 = json!({
            "contents": {
                "singleColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [{
                                        "musicCarouselShelfRenderer": {
                                            "header": {"musicCarouselShelfBasicHeaderRenderer": {"title": {"runs": [{"text": "Послушать ещё раз"}]}}},
                                            "contents": [{
                                                "musicTwoRowItemRenderer": {
                                                    "title": {"runs": [{"text": "Риплей Микс"}]},
                                                    "subtitle": {"runs": [{"text": "Микс • YouTube Music"}]},
                                                    "navigationEndpoint": {"browseEndpoint": {"browseId": "VLRDTMAK5uy_replay123"}}
                                                }
                                            }]
                                        }
                                    }],
                                    "continuations": [{
                                        "nextContinuationData": {"continuation": "tok_page_2"}
                                    }]
                                }
                            }
                        }
                    }]
                }
            }
        });
        assert_eq!(extract_home_continuation(&page1).as_deref(), Some("tok_page_2"));

        let page2 = json!({
            "continuationContents": {
                "sectionListContinuation": {
                    "contents": [{
                        "musicCarouselShelfRenderer": {
                            "header": {"musicCarouselShelfBasicHeaderRenderer": {"title": {"runs": [{"text": "Миксы для вас"}]}}},
                            "contents": [
                                {
                                    "musicTwoRowItemRenderer": {
                                        "title": {"runs": [{"text": "Мой супермикс"}]},
                                        "subtitle": {"runs": [{"text": "ALBLAK 52, Drake"}]},
                                        "navigationEndpoint": {"browseEndpoint": {"browseId": "VLRDTMAK5uy_supermix1"}}
                                    }
                                },
                                {
                                    "musicTwoRowItemRenderer": {
                                        "title": {"runs": [{"text": "Мой микс 3"}]},
                                        "subtitle": {"runs": [{"text": "Bru-C, High Contrast"}]},
                                        "navigationEndpoint": {"browseEndpoint": {"browseId": "VLRDTMAK5uy_mix3"}}
                                    }
                                }
                            ]
                        }
                    }],
                    "continuations": [{
                        "nextContinuationData": {"continuation": "tok_page_3"}
                    }]
                }
            }
        });
        let page4 = json!({
            "continuationContents": {
                "sectionListContinuation": {
                    "contents": [
                        {
                            "musicCarouselShelfRenderer": {
                                "header": {"musicCarouselShelfBasicHeaderRenderer": {"title": {"runs": [{"text": "Находки дня"}]}}},
                                "contents": [{
                                    "musicTwoRowItemRenderer": {
                                        "title": {"runs": [{"text": "Рекомендации для вас"}]},
                                        "subtitle": {"runs": [{"text": "Offset, BATO"}]},
                                        "navigationEndpoint": {"browseEndpoint": {"browseId": "VLRDTMAK5uy_disc1"}}
                                    }
                                }]
                            }
                        },
                        {
                            "musicCarouselShelfRenderer": {
                                "header": {"musicCarouselShelfBasicHeaderRenderer": {"title": {"runs": [{"text": "New Year's Eve celebrations"}]}}},
                                "contents": [{
                                    "musicTwoRowItemRenderer": {
                                        "title": {"runs": [{"text": "NYE Party"}]},
                                        "subtitle": {"runs": [{"text": "YouTube Music"}]},
                                        "navigationEndpoint": {"browseEndpoint": {"browseId": "VLRDCLAK5uy_nye1"}}
                                    }
                                }]
                            }
                        }
                    ]
                }
            }
        });

        let mut cat = parse_home(&page1);
        merge_home_catalog(&mut cat, parse_home(&page2));
        merge_home_catalog(&mut cat, parse_home(&page4));
        // Duplicate merge should be idempotent
        merge_home_catalog(&mut cat, parse_home(&page2));

        let keys: Vec<(&str, Option<u8>)> = cat
            .mixes
            .iter()
            .map(|m| (m.key.as_str(), m.mix_index))
            .collect();
        assert_eq!(
            keys,
            vec![
                ("supermix", None),
                ("discover", None),
                ("replay", None),
                ("my_mix", Some(3)),
            ]
        );
        assert_eq!(cat.seasonal.len(), 1);
        assert_eq!(cat.seasonal[0].title, "New Year's Eve celebrations");
    }

    #[test]
    fn rank_seasonal_playlists_prefers_clean_russian_titles_over_seo_spam() {
        let items = vec![
            PersonalMix {
                key: "featured".into(),
                title: "НОВЫЙ ГОД 2027 ХИТЫ 2026 КОНЦЕРТ КЛИПЫ РЕМИКС СЛУШАТЬ ОНЛАЙН БЕЗ РЕКЛАМЫ СБОРНИК 2026".into(),
                subtitle: "Spam Channel".into(),
                playlist_id: "PL_spam".into(),
                mix_index: None,
            },
            PersonalMix {
                key: "featured".into(),
                title: "Русские новогодние песни".into(),
                subtitle: "Community".into(),
                playlist_id: "PL_clean_ru".into(),
                mix_index: None,
            },
            PersonalMix {
                key: "featured".into(),
                title: "Русские новогодние песни".into(),
                subtitle: "Duplicate".into(),
                playlist_id: "PL_clean_ru".into(),
                mix_index: None,
            },
            PersonalMix {
                key: "featured".into(),
                title: "Christmas Hits".into(),
                subtitle: "YouTube Music".into(),
                playlist_id: "RDCLAK5uy_en".into(),
                mix_index: None,
            },
        ];
        let ranked = rank_seasonal_playlists(items, "русские новогодние песни");
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].playlist_id, "PL_clean_ru");
        assert_eq!(ranked.last().unwrap().playlist_id, "PL_spam");
    }

    #[test]
    fn empty_catalog_cache_is_not_saved_or_loaded() {
        let dir = std::env::temp_dir().join(format!(
            "ytm-empty-cache-test-{}",
            hex::encode(random::<4>().unwrap_or([1, 2, 3, 4]))
        ));
        let path = dir.join("ytm-catalog-cache.json.gz");
        let empty = CatalogCache {
            fetched_at_unix: (now() / 1000).max(0) as u64,
            authed: true,
            cookies_expired: false,
            ..Default::default()
        };
        assert!(!empty.has_content());
        save_catalog_cache(&path, &empty);
        assert!(!path.exists(), "empty catalog should not be written to disk");

        // Even if an empty gzipped catalog already existed on disk, load_catalog_cache rejects it.
        std::fs::create_dir_all(&dir).unwrap();
        let bytes = serde_json::to_vec(&empty).unwrap();
        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(&bytes).unwrap();
        std::fs::write(&path, enc.finish().unwrap()).unwrap();
        assert!(load_catalog_cache(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
