//! Sampling and card assembly, independent of UI events, player windows and cover downloads.

use crate::core::cache::Cache;
use crate::{
    core::playlist::{Playlist, SourceKind},
    error::{AppError, AppResult},
    model::{CanonicalSongMetadata, SongCardDto},
    platforms::{self, SongDetailLoader},
    settings::music_setting::{MusicSetting, SourceConfig},
    storage::LibraryStore,
};
use rand::seq::SliceRandom;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Display,
    future::Future,
    sync::Arc,
};
use tokio::time::Instant;

pub const MAX_SONGS_PER_BATCH: usize = 15;

#[derive(Debug, Clone, PartialEq)]
pub struct DiscoverResult {
    pub songs: Vec<SongCardDto>,
    pub total_song_count: usize,
    pub mystery_count: usize,
}

/// Select unique IDs from one source and mark the tail as mystery tracks.
/// The configured total is capped at fifteen, matching the desktop behavior.
pub fn select_batch(
    playlist: &Playlist,
    normal_count: usize,
    have_mystery: bool,
    mystery_count: usize,
) -> AppResult<DiscoverResult> {
    select_batch_excluding(
        playlist,
        normal_count,
        have_mystery,
        mystery_count,
        &HashSet::new(),
    )
}

pub fn select_batch_excluding(
    playlist: &Playlist,
    normal_count: usize,
    have_mystery: bool,
    mystery_count: usize,
    excluded_song_ids: &HashSet<String>,
) -> AppResult<DiscoverResult> {
    select_batch_weighted(
        playlist,
        normal_count,
        have_mystery,
        mystery_count,
        excluded_song_ids,
        &HashMap::new(),
    )
}

pub fn select_batch_weighted(
    playlist: &Playlist,
    normal_count: usize,
    have_mystery: bool,
    mystery_count: usize,
    excluded_song_ids: &HashSet<String>,
    weights: &HashMap<String, f64>,
) -> AppResult<DiscoverResult> {
    let normal_count = normal_count.clamp(1, MAX_SONGS_PER_BATCH);
    let mystery_count = if have_mystery {
        mystery_count.min(MAX_SONGS_PER_BATCH - normal_count)
    } else {
        0
    };
    let eligible = playlist.eligible_song_ids(excluded_song_ids);
    let picked = if weights.is_empty() {
        eligible
            .choose_multiple(&mut rand::thread_rng(), normal_count + mystery_count)
            .map(|id| (*id).to_owned())
            .collect()
    } else {
        select_weighted_ids(
            &eligible,
            normal_count + mystery_count,
            weights,
            &mut rand::thread_rng(),
        )?
    };
    if picked.is_empty() {
        return Err(AppError::Platform(
            "歌单没有可发现的歌曲，请更新歌单或选择其他歌单".into(),
        ));
    }
    let songs: Vec<_> = picked
        .into_iter()
        .enumerate()
        .map(|(index, song_id)| SongCardDto {
            song_id,
            mystery_mode: index >= normal_count,
            platform: playlist.platform.clone(),
            source_id: playlist.source_id.clone(),
            source_kind: playlist.source_kind.as_str().into(),
            ..Default::default()
        })
        .collect();
    Ok(DiscoverResult {
        total_song_count: playlist.song_ids.len(),
        mystery_count: songs.iter().filter(|song| song.mystery_mode).count(),
        songs,
    })
}

fn select_weighted_ids(
    ids: &[&str],
    count: usize,
    weights: &HashMap<String, f64>,
    rng: &mut impl rand::Rng,
) -> AppResult<Vec<String>> {
    use rand::distributions::{Distribution, WeightedIndex};
    let count = count.min(ids.len());
    if count == 0 {
        return Ok(Vec::new());
    }
    // Public callers can supply weights directly. Keep every candidate
    // selectable even for invalid input, without truncating decimal weights.
    let mut distribution = WeightedIndex::new(ids.iter().map(|id| {
        let weight = weights.get(*id).copied().unwrap_or(100.0);
        if weight.is_finite() {
            weight.clamp(1.0, 100_000.0)
        } else {
            1.0
        }
    }))
    .map_err(|_| AppError::Platform("错误：发现权重设置无效".into()))?;
    let mut picked = Vec::with_capacity(count);
    for pick in 0..count {
        let index = distribution.sample(rng);
        picked.push(ids[index].to_owned());
        if pick + 1 < count {
            distribution
                .update_weights(&[(index, &0.0)])
                .map_err(|_| AppError::Platform("错误：发现权重设置无效".into()))?;
        }
    }
    Ok(picked)
}

/// Convenience entry for explicit local storage; platform/UI code is not involved.
pub struct DiscoverASong {
    pub platform: String,
    pub source_kind: SourceKind,
    pub source_id: String,
}

impl DiscoverASong {
    pub fn new(platform: String, source_kind: SourceKind, source_id: String) -> Self {
        Self {
            platform,
            source_kind,
            source_id,
        }
    }

    pub fn get_songs(
        &self,
        store: &LibraryStore,
        normal_count: usize,
        have_mystery: bool,
        mystery_count: usize,
    ) -> AppResult<DiscoverResult> {
        select_batch(
            &store.load_playlist(&self.platform, &self.source_id, self.source_kind)?,
            normal_count,
            have_mystery,
            mystery_count,
        )
    }
}

/// Load details for a batch from the selected playlist/album snapshot.
/// Cover image bytes are prepared by a separate service before presentation.
pub async fn load_one_batch(
    source_data: &Value,
    source: &SourceConfig,
    setting: &MusicSetting,
) -> AppResult<Vec<SongCardDto>> {
    let loader = platforms::detail_loader_for(&source.platform)?;
    load_one_batch_with_loader(source_data, source, setting, loader.as_ref()).await
}

/// Injectable variant for other callers, platform extensions and offline tests.
pub async fn load_one_batch_with_loader(
    source_data: &Value,
    source: &SourceConfig,
    setting: &MusicSetting,
    loader: &dyn SongDetailLoader,
) -> AppResult<Vec<SongCardDto>> {
    load_batch(
        source_data,
        source,
        setting,
        loader,
        None,
        &HashSet::new(),
        &HashMap::new(),
    )
    .await
}

/// Recent successful details are shared by foreground and preloaded batches.
pub async fn load_one_batch_cached(
    source_data: &Value,
    source: &SourceConfig,
    setting: &MusicSetting,
    cache: &Cache,
    excluded_song_ids: &HashSet<String>,
) -> AppResult<Vec<SongCardDto>> {
    load_one_batch_cached_weighted(
        source_data,
        source,
        setting,
        cache,
        excluded_song_ids,
        &HashMap::new(),
    )
    .await
}

pub async fn load_one_batch_cached_weighted(
    source_data: &Value,
    source: &SourceConfig,
    setting: &MusicSetting,
    cache: &Cache,
    excluded_song_ids: &HashSet<String>,
    weights: &HashMap<String, f64>,
) -> AppResult<Vec<SongCardDto>> {
    let loader = platforms::detail_loader_for(&source.platform)?;
    load_batch(
        source_data,
        source,
        setting,
        loader.as_ref(),
        Some(cache),
        excluded_song_ids,
        weights,
    )
    .await
}

async fn load_batch(
    source_data: &Value,
    source: &SourceConfig,
    setting: &MusicSetting,
    loader: &dyn SongDetailLoader,
    cache: Option<&Cache>,
    excluded_song_ids: &HashSet<String>,
    weights: &HashMap<String, f64>,
) -> AppResult<Vec<SongCardDto>> {
    let kind = SourceKind::parse(&source.source_kind)?;
    let playlist = Playlist::from_json(&source.platform, kind, &source.source_id, source_data)?;
    let snapshot = format!("{:x}", md5::compute(serde_json::to_vec(source_data)?));
    load_prepared_batch(
        source_data,
        &playlist,
        &snapshot,
        setting,
        loader,
        cache,
        excluded_song_ids,
        weights,
    )
    .await
}

pub(crate) struct PreparedCards {
    pub songs: Vec<SongCardDto>,
    pub complete: bool,
}

const MAX_REFILL_ROUNDS: usize = 2;

pub(crate) async fn load_pool_batch(
    pool: &super::source_snapshot::SourcePool,
    setting: &MusicSetting,
    cache: &Cache,
    excluded_song_ids: &HashSet<String>,
    weights: &HashMap<String, f64>,
    deadline: Instant,
    existing: Option<Vec<SongCardDto>>,
    background: bool,
    report_failure: &(dyn Fn(&str) + Sync),
) -> AppResult<PreparedCards> {
    let slots = match existing {
        Some(slots) => slots,
        None => {
            select_batch_weighted(
                pool.playlist(),
                setting.normal_song_count as usize,
                setting.mystery_songs_enabled,
                setting.mystery_song_count as usize,
                excluded_song_ids,
                weights,
            )?
            .songs
        }
    };
    let loader = platforms::detail_loader_for(&pool.playlist().platform)?;
    fill_pool_slots(
        pool,
        setting,
        cache,
        excluded_song_ids,
        weights,
        deadline,
        slots,
        loader.as_ref(),
        background,
        report_failure,
    )
    .await
}

async fn fill_pool_slots(
    pool: &super::source_snapshot::SourcePool,
    setting: &MusicSetting,
    cache: &Cache,
    excluded_song_ids: &HashSet<String>,
    weights: &HashMap<String, f64>,
    deadline: Instant,
    mut slots: Vec<SongCardDto>,
    loader: &dyn SongDetailLoader,
    background: bool,
    report_failure: &(dyn Fn(&str) + Sync),
) -> AppResult<PreparedCards> {
    let desired = slots.len();
    let mut attempted = excluded_song_ids.clone();
    attempted.extend(slots.iter().map(|song| song.song_id.clone()));
    let mut pending: Vec<_> = slots
        .iter()
        .enumerate()
        .filter_map(|(index, song)| (!song.details_ready()).then_some(index))
        .collect();

    for round in 0..=MAX_REFILL_ROUNDS {
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for index in pending {
            let mut song = slots[index].clone();
            let source = pool.assign_source(&mut song);
            song.cover_data_uri = None;
            song.cover_error = None;
            // Source-independent Web details can share one request across the enabled sources.
            let group = if loader.persistent_details() {
                0
            } else {
                source
            };
            groups.entry(group).or_default().push((index, song));
        }
        let mut blocked = false;
        for (source_index, group) in groups {
            let source = &pool.sources[source_index];
            let (indices, songs): (Vec<_>, Vec<_>) = group.into_iter().unzip();
            let loaded = load_selected_cards(
                songs,
                &source.raw,
                &source.fingerprint,
                setting,
                loader,
                Some(cache),
                Some(deadline),
                background,
            )
            .await;
            if let Some(code) = loaded.diagnostic {
                report_failure(code);
            }
            for (index, song) in indices.into_iter().zip(loaded.songs) {
                slots[index] = song;
            }
            if loaded.blocked || Instant::now() >= deadline {
                blocked = true;
                break;
            }
        }
        if blocked
            && !background
            && loader.persistent_details()
            && cache.detail_on_cooldown(&pool.playlist().platform)
        {
            let _ = until(
                Some(deadline),
                refill_from_cache(pool, setting, cache, &mut attempted, weights, &mut slots),
            )
            .await;
        }
        if blocked || round == MAX_REFILL_ROUNDS {
            break;
        }
        let holes: Vec<_> = slots
            .iter()
            .enumerate()
            .filter_map(|(index, song)| (!song.details_ready()).then_some(index))
            .collect();
        if holes.is_empty()
            || !pool
                .playlist()
                .song_ids
                .iter()
                .any(|id| !id.is_empty() && !attempted.contains(id))
        {
            break;
        }
        let replacements =
            select_batch_weighted(pool.playlist(), holes.len(), false, 0, &attempted, weights)?
                .songs;
        pending = Vec::with_capacity(replacements.len());
        for (index, mut song) in holes.into_iter().zip(replacements) {
            song.mystery_mode = slots[index].mystery_mode;
            attempted.insert(song.song_id.clone());
            slots[index] = song;
            pending.push(index);
        }
    }
    let error = slots.iter().find_map(|song| song.detail_error.clone());
    slots.retain(SongCardDto::details_ready);
    if slots.is_empty() {
        return Err(AppError::Platform(
            error.unwrap_or_else(|| "歌曲信息不可用，请重试".into()),
        ));
    }
    Ok(PreparedCards {
        complete: slots.len() == desired,
        songs: slots,
    })
}

async fn load_prepared_batch(
    source_data: &Value,
    playlist: &Playlist,
    snapshot: &str,
    setting: &MusicSetting,
    loader: &dyn SongDetailLoader,
    cache: Option<&Cache>,
    excluded_song_ids: &HashSet<String>,
    weights: &HashMap<String, f64>,
) -> AppResult<Vec<SongCardDto>> {
    let selected = select_batch_weighted(
        playlist,
        setting.normal_song_count as usize,
        setting.mystery_songs_enabled,
        setting.mystery_song_count as usize,
        excluded_song_ids,
        weights,
    )?;
    Ok(load_selected_cards(
        selected.songs,
        source_data,
        snapshot,
        setting,
        loader,
        cache,
        None,
        false,
    )
    .await
    .songs)
}

struct LoadedCards {
    songs: Vec<SongCardDto>,
    blocked: bool,
    diagnostic: Option<&'static str>,
}

async fn until<T>(deadline: Option<Instant>, task: impl Future<Output = T>) -> Option<T> {
    match deadline {
        Some(deadline) => tokio::time::timeout_at(deadline, task).await.ok(),
        None => Some(task.await),
    }
}

fn detail_timeout() -> AppError {
    AppError::Http("错误：网络连接超时".into())
}

async fn load_selected_cards(
    selected: Vec<SongCardDto>,
    source_data: &Value,
    snapshot: &str,
    setting: &MusicSetting,
    loader: &dyn SongDetailLoader,
    cache: Option<&Cache>,
    deadline: Option<Instant>,
    background: bool,
) -> LoadedCards {
    if loader.supports_batch_details() {
        let mut details = load_batch_canonical_details(
            source_data,
            &selected,
            loader,
            cache,
            snapshot,
            deadline,
            background,
        )
        .await;
        let failure = details
            .values()
            .filter_map(|detail| detail.as_ref().err())
            .max_by_key(|error| error.blocks_detail_requests());
        let blocked = failure.is_some_and(|error| error.blocks_detail_requests());
        let diagnostic = failure.map(|error| error.diagnostic_code());
        let songs = selected
            .into_iter()
            .map(|song| {
                let detail = details
                    .remove(&song.song_id)
                    .unwrap_or_else(|| Err(Arc::new(detail_timeout())));
                assemble_card(song, source_data, setting, detail)
            })
            .collect();
        return LoadedCards {
            songs,
            blocked,
            diagnostic,
        };
    }
    let mut songs = Vec::with_capacity(selected.len());
    let mut selected = selected.into_iter();
    let mut blocked = false;
    let mut diagnostic = None;
    let load = |song: Option<SongCardDto>| async move {
        let song = song?;
        let detail = until(
            deadline,
            load_canonical_detail(source_data, &song, loader, cache, snapshot),
        )
        .await
        .unwrap_or_else(|| Err(detail_timeout()));
        let blocked = detail
            .as_ref()
            .is_err_and(|error| error.blocks_detail_requests());
        let code = detail.as_ref().err().map(AppError::diagnostic_code);
        Some((
            assemble_card(song, source_data, setting, detail),
            blocked,
            code,
        ))
    };
    loop {
        let group = [
            selected.next(),
            selected.next(),
            selected.next(),
            selected.next(),
        ];
        if group.iter().all(Option::is_none) {
            break;
        }
        let [a, b, c, d] = group;
        let (a, b, c, d) = tokio::join!(load(a), load(b), load(c), load(d));
        for (song, requests_blocked, code) in [a, b, c, d].into_iter().flatten() {
            songs.push(song);
            if requests_blocked || diagnostic.is_none() {
                diagnostic = code;
            }
            blocked |= requests_blocked;
        }
        if deadline.is_some_and(|deadline| blocked || Instant::now() >= deadline) {
            break;
        }
    }
    LoadedCards {
        songs,
        blocked,
        diagnostic,
    }
}

pub async fn load_one_card_cached(
    source_data: &Value,
    setting: &MusicSetting,
    cache: &Cache,
    song: SongCardDto,
) -> AppResult<SongCardDto> {
    let loader = platforms::detail_loader_for(&song.platform)?;
    let snapshot = format!("{:x}", md5::compute(serde_json::to_vec(source_data)?));
    load_card(
        Some(song),
        source_data,
        setting,
        loader.as_ref(),
        Some(cache),
        &snapshot,
    )
    .await
    .ok_or_else(|| AppError::Platform("歌曲信息不可用".into()))
}

pub(crate) async fn load_snapshot_card(
    snapshot: &super::source_snapshot::SourceSnapshot,
    setting: &MusicSetting,
    cache: &Cache,
    song: SongCardDto,
) -> AppResult<SongCardDto> {
    let loader = platforms::detail_loader_for(&song.platform)?;
    let detail = load_canonical_detail(
        &snapshot.raw,
        &song,
        loader.as_ref(),
        Some(cache),
        &snapshot.fingerprint,
    )
    .await?;
    Ok(assemble_card(
        song,
        &snapshot.raw,
        setting,
        Ok::<_, AppError>(detail),
    ))
}

async fn load_card(
    song: Option<SongCardDto>,
    source_data: &Value,
    setting: &MusicSetting,
    loader: &dyn SongDetailLoader,
    cache: Option<&Cache>,
    snapshot: &str,
) -> Option<SongCardDto> {
    let song = song?;
    let detail = load_canonical_detail(source_data, &song, loader, cache, snapshot).await;
    Some(assemble_card(song, source_data, setting, detail))
}

fn assemble_card(
    mut song: SongCardDto,
    source_data: &Value,
    setting: &MusicSetting,
    detail: Result<platforms::SongDetail, impl Display>,
) -> SongCardDto {
    song.real_metadata = None;
    song.detail_error = None;
    match detail {
        Ok(detail) => {
            song.playback_metadata = detail.playback_metadata;
            song.real_metadata = Some(CanonicalSongMetadata {
                title: detail.name.clone(),
                artist_names: detail.artist_names.clone(),
            });
            song.title = detail.name;
            song.artist_names = detail.artist_names;
            song.album_pic_url = detail.album_pic_url;
            song.real_cover_url = Some(song.album_pic_url.clone());
        }
        Err(error) => {
            song.title = format!("歌曲 {}", song.song_id);
            song.detail_error = Some(error.to_string());
        }
    }
    // Mask only the discovery projection; history keeps the canonical metadata.
    if song.mystery_mode {
        song.title = "???".into();
        song.artist_names = vec!["???".into()];
        // The empty mystery cover selects the desktop's bundled question asset.
        song.album_pic_url = setting.mystery_cover.clone();
    }
    song.filename = if song.platform == platforms::names::LOCAL {
        source_data["tracks_info"]
            .as_array()
            .and_then(|tracks| {
                tracks
                    .iter()
                    .find(|t| t["id"].as_str() == Some(&song.song_id))
            })
            .and_then(|t| t["path"].as_str())
            .unwrap_or("")
            .into()
    } else if song.platform == platforms::names::KUGOU {
        platforms::kugou::get_json::find_song_info(source_data, &song.song_id)
            .and_then(|info| info["filename"].as_str())
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };
    song
}

fn web_detail_key(platform: &str, id: &str) -> String {
    format!("web-song-v1:{platform}:{id}")
}

/// Restrict a draw to the current pool's cached IDs. Hashing the keys uses the
/// existing disk index off the async executor, without opening every detail file.
pub(crate) async fn exclude_uncached(
    playlist: &Playlist,
    cache: &Cache,
    excluded: &mut HashSet<String>,
) {
    let memory = cache.memory_detail_keys().await;
    let disk = cache.image_disk();
    let platform = playlist.platform.clone();
    let ids = playlist.song_ids.clone();
    if let Ok(absent) = tokio::task::spawn_blocking(move || {
        ids.into_iter()
            .filter(|id| {
                let key = web_detail_key(&platform, id);
                !memory.contains(&key) && !disk.as_ref().is_some_and(|d| d.contains_detail(&key))
            })
            .collect::<Vec<_>>()
    })
    .await
    {
        excluded.extend(absent);
    }
}

async fn refill_from_cache(
    pool: &super::source_snapshot::SourcePool,
    setting: &MusicSetting,
    cache: &Cache,
    attempted: &mut HashSet<String>,
    weights: &HashMap<String, f64>,
    slots: &mut [SongCardDto],
) {
    let mut holes = slots
        .iter()
        .enumerate()
        .filter_map(|(i, song)| (!song.details_ready()).then_some(i))
        .rev()
        .collect::<Vec<_>>();
    if holes.is_empty() {
        return;
    }
    exclude_uncached(pool.playlist(), cache, attempted).await;
    // A file in the index may be expired, corrupt or concurrently evicted.
    for _ in 0..=MAX_REFILL_ROUNDS {
        let Ok(draw) =
            select_batch_weighted(pool.playlist(), holes.len(), false, 0, attempted, weights)
        else {
            break;
        };
        for mut song in draw.songs {
            attempted.insert(song.song_id.clone());
            let key = web_detail_key(&song.platform, &song.song_id);
            let Some(detail) = cache.read_song_detail(&key, true).await else {
                continue;
            };
            let index = holes.pop().unwrap();
            song.mystery_mode = slots[index].mystery_mode;
            let source = pool.assign_source(&mut song);
            slots[index] = assemble_card(
                song,
                &pool.sources[source].raw,
                setting,
                Ok::<_, AppError>(detail),
            );
        }
        if holes.is_empty() {
            break;
        }
    }
}

fn detail_key(song: &SongCardDto, snapshot: &str, persistent: bool) -> String {
    if persistent {
        return web_detail_key(&song.platform, &song.song_id);
    }
    format!(
        "{snapshot}:{}:{}:{}:{}",
        song.platform, song.source_kind, song.source_id, song.song_id
    )
}

/// Retry transient requests once. Permanent failures and throttling must not create a request storm.
fn retryable_detail_error(error: &AppError) -> bool {
    matches!(
        error.diagnostic_code(),
        "timeout" | "connection_failed" | "request_failed" | "http_5xx" | "missing"
    )
}

async fn load_detail_with_retry(
    source_data: &Value,
    song: &SongCardDto,
    loader: &dyn SongDetailLoader,
    cache: Option<&Cache>,
) -> AppResult<platforms::SongDetail> {
    let request = || async {
        if cache.is_some_and(|cache| cache.detail_on_cooldown(&song.platform)) {
            return Err(detail_cooldown());
        }
        if let Some(cache) = cache.filter(|_| loader.persistent_details()) {
            cache.count_detail_request(false);
        }
        let result = loader
            .load_song_detail(source_data, &song.song_id, false, "")
            .await;
        if let (Some(cache), Err(error)) = (cache, &result) {
            cache.observe_detail_error(&song.platform, error);
        }
        result
    };
    let first = request().await;
    if first.as_ref().is_err_and(retryable_detail_error) {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        request().await
    } else {
        first
    }
}

fn detail_cooldown() -> AppError {
    AppError::Http("错误：平台请求暂缓，请稍后重试".into())
}

async fn load_batch_canonical_details(
    source_data: &Value,
    songs: &[SongCardDto],
    loader: &dyn SongDetailLoader,
    cache: Option<&Cache>,
    snapshot: &str,
    deadline: Option<Instant>,
    background: bool,
) -> HashMap<String, Result<platforms::SongDetail, Arc<AppError>>> {
    let mut prepared = HashMap::new();
    let persistent = loader.persistent_details();
    let epoch = cache.map_or(0, Cache::image_epoch);
    let platform = songs.first().map_or("", |song| song.platform.as_str());
    let request = async {
        let mut missing = Vec::new();
        for song in songs {
            let key = detail_key(song, snapshot, persistent);
            match if let Some(cache) = cache {
                cache.read_song_detail(&key, persistent).await
            } else {
                None
            } {
                Some(detail) => {
                    prepared.insert(song.song_id.clone(), Ok(detail));
                }
                None => missing.push((song.song_id.clone(), key)),
            }
        }
        // Consistent lock ordering prevents overlapping foreground/background batches from deadlocking.
        missing.sort_by(|a, b| a.1.cmp(&b.1));
        let mut locks = Vec::new();
        if let Some(cache) = cache {
            for (_, key) in &missing {
                locks.push(cache.detail_request_lock(key).await);
            }
        }
        let mut retry = false;
        while !missing.is_empty() {
            let mut guards = Vec::new();
            for lock in &locks {
                guards.push(lock.lock().await);
            }
            let mut pending = Vec::new();
            for (id, key) in missing {
                match if let Some(cache) = cache {
                    cache.read_song_detail(&key, persistent).await
                } else {
                    None
                } {
                    Some(detail) => {
                        prepared.insert(id, Ok(detail));
                    }
                    None => pending.push((id, key)),
                }
            }
            if pending.is_empty() {
                break;
            }
            let slot = if let Some(cache) = cache {
                Some(cache.detail_slot().await)
            } else {
                None
            };
            let ids: Vec<_> = pending.iter().map(|(id, _)| id.clone()).collect();
            let result = if cache.is_some_and(|cache| cache.detail_on_cooldown(platform)) {
                Err(detail_cooldown())
            } else {
                if let Some(cache) = cache.filter(|_| persistent) {
                    if background {
                        if let Some(next) = cache.preload_delay(platform) {
                            // A foreground draw may take these IDs while we wait.
                            drop(slot);
                            drop(guards);
                            missing = pending;
                            tokio::time::sleep_until(next).await;
                            continue;
                        }
                    }
                    cache.count_detail_request(background);
                }
                loader.load_batch_details(source_data, &ids).await
            };
            match result {
                Ok(mut results) => {
                    let blocked = results.values().any(|detail| {
                        detail
                            .as_ref()
                            .is_err_and(|error| error.blocks_detail_requests())
                    });
                    for (id, key) in std::mem::take(&mut pending) {
                        let detail = results.remove(&id).unwrap_or_else(|| {
                            Err(AppError::NotFound(format!("歌曲 {id} 不可读取")))
                        });
                        if let (Some(cache), Err(error)) = (cache, &detail) {
                            cache.observe_detail_error(platform, error);
                        }
                        if !retry && !blocked && detail.as_ref().is_err_and(retryable_detail_error)
                        {
                            pending.push((id, key));
                        } else {
                            let cached = detail.as_ref().ok().cloned();
                            prepared.insert(id, detail.map_err(Arc::new));
                            if let (Some(cache), Some(detail)) = (cache, cached) {
                                cache
                                    .remember_song_detail(key, detail, persistent, epoch)
                                    .await;
                            }
                        }
                    }
                }
                Err(error) if !retry && retryable_detail_error(&error) => {}
                Err(error) => {
                    if let Some(cache) = cache {
                        cache.observe_detail_error(platform, &error);
                    }
                    let error = Arc::new(error);
                    for (id, _) in pending.drain(..) {
                        prepared.insert(id, Err(error.clone()));
                    }
                }
            }
            if pending.is_empty() {
                break;
            }
            drop(slot);
            drop(guards);
            missing = pending;
            retry = true;
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    };
    let _ = until(deadline, request).await;
    prepared
}

/// Normal and mystery cards share successful details; the cache always stores true metadata.
async fn load_canonical_detail(
    source_data: &Value,
    song: &SongCardDto,
    loader: &dyn SongDetailLoader,
    cache: Option<&Cache>,
    snapshot: &str,
) -> AppResult<platforms::SongDetail> {
    let persistent = loader.persistent_details();
    let epoch = cache.map_or(0, Cache::image_epoch);
    let key = detail_key(song, snapshot, persistent);
    let cached = if let Some(cache) = cache {
        cache.read_song_detail(&key, persistent).await
    } else {
        None
    };
    match cached {
        Some(detail) => Ok(detail),
        None => {
            let request_lock = if let Some(cache) = cache {
                Some(cache.detail_request_lock(&key).await)
            } else {
                None
            };
            let _request_guard = if let Some(lock) = &request_lock {
                Some(lock.lock().await)
            } else {
                None
            };
            let cached = if let Some(cache) = cache {
                cache.read_song_detail(&key, persistent).await
            } else {
                None
            };
            if let Some(detail) = cached {
                Ok(detail)
            } else {
                let _slot = if let Some(cache) = cache {
                    Some(cache.detail_slot().await)
                } else {
                    None
                };
                let loaded = load_detail_with_retry(source_data, song, loader, cache).await;
                if let (Some(cache), Ok(detail)) = (cache, &loaded) {
                    cache
                        .remember_song_detail(key, detail.clone(), persistent, epoch)
                        .await;
                }
                loaded
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct BatchLoader {
        calls: AtomicUsize,
        failures: AtomicUsize,
        permanent: bool,
        omitted: Option<String>,
    }
    impl BatchLoader {
        fn new(failures: usize) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                failures: AtomicUsize::new(failures),
                permanent: false,
                omitted: None,
            }
        }
    }
    #[async_trait::async_trait]
    impl SongDetailLoader for BatchLoader {
        fn supports_batch_details(&self) -> bool {
            true
        }
        async fn load_batch_details(
            &self,
            _: &Value,
            ids: &[String],
        ) -> AppResult<HashMap<String, AppResult<platforms::SongDetail>>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self
                .failures
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return Err(AppError::Http(
                    if self.permanent {
                        "错误：访问受限"
                    } else {
                        "错误：网络请求失败"
                    }
                    .into(),
                ));
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            Ok(ids
                .iter()
                .filter(|id| self.omitted.as_ref() != Some(*id))
                .map(|id| {
                    (
                        id.clone(),
                        Ok(platforms::SongDetail {
                            playback_metadata: Default::default(),
                            name: format!("real {id}"),
                            artist_names: vec!["Artist".into()],
                            album_pic_url: String::new(),
                            real_window_name: id.clone(),
                        }),
                    )
                })
                .collect())
        }
        async fn load_song_detail(
            &self,
            _: &Value,
            _: &str,
            _: bool,
            _: &str,
        ) -> AppResult<platforms::SongDetail> {
            panic!("batch-capable loader must not make per-card requests")
        }
    }
    fn batch_setting() -> MusicSetting {
        MusicSetting {
            normal_song_count: 3,
            mystery_songs_enabled: true,
            mystery_song_count: 1,
            ..Default::default()
        }
    }
    async fn prepare_fixture_batch(
        raw: &Value,
        loader: &BatchLoader,
        cache: &Cache,
    ) -> Vec<SongCardDto> {
        load_batch(
            raw,
            &source("NeteaseCloudMusic"),
            &batch_setting(),
            loader,
            Some(cache),
            &HashSet::new(),
            &HashMap::new(),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn overlapping_batches_share_one_request_and_mask_only_the_projection() {
        let raw = json!({"song_ids":["1","2","3","4"]});
        let loader = BatchLoader::new(0);
        let cache = Cache::new();
        let (a, b) = tokio::join!(
            prepare_fixture_batch(&raw, &loader, &cache),
            prepare_fixture_batch(&raw, &loader, &cache)
        );
        assert_eq!(loader.calls.load(Ordering::SeqCst), 1);
        for songs in [a, b] {
            assert!(songs.iter().all(|song| song.detail_error.is_none()));
            assert_eq!(songs[3].title, "???");
            assert!(songs[3]
                .real_metadata
                .as_ref()
                .unwrap()
                .title
                .starts_with("real "));
        }
        let refreshed = json!({"song_ids":["1","2","3","4"],"revision":2});
        prepare_fixture_batch(&refreshed, &loader, &cache).await;
        assert_eq!(loader.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn transient_detail_failure_retries_once_and_caches_only_success() {
        let raw = json!({"song_ids":["1","2","3","4"]});
        let loader = BatchLoader::new(1);
        let cache = Cache::new();
        let songs = prepare_fixture_batch(&raw, &loader, &cache).await;
        assert_eq!(loader.calls.load(Ordering::SeqCst), 2);
        assert!(songs.iter().all(|song| song.detail_error.is_none()));
        prepare_fixture_batch(&raw, &loader, &cache).await;
        assert_eq!(loader.calls.load(Ordering::SeqCst), 2);
        let bad = BatchLoader::new(2);
        let fresh_cache = Cache::new();
        assert!(prepare_fixture_batch(&raw, &bad, &fresh_cache)
            .await
            .iter()
            .all(|song| song.detail_error.is_some()));
        assert_eq!(bad.calls.load(Ordering::SeqCst), 2);
        assert!(prepare_fixture_batch(&raw, &bad, &fresh_cache)
            .await
            .iter()
            .all(|song| song.detail_error.is_none()));
        assert_eq!(bad.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn permanent_failure_does_not_retry_and_missing_rows_do_not_erase_neighbours() {
        let raw = json!({"song_ids":["1","2","3","4"]});
        let mut loader = BatchLoader::new(1);
        loader.permanent = true;
        let cache = Cache::new();
        assert!(prepare_fixture_batch(&raw, &loader, &cache)
            .await
            .iter()
            .all(|song| song.detail_error.is_some()));
        assert_eq!(loader.calls.load(Ordering::SeqCst), 1);
        loader.omitted = Some("3".into());
        let songs = prepare_fixture_batch(&raw, &loader, &cache).await;
        assert_eq!(
            songs
                .iter()
                .filter(|song| song.detail_error.is_some())
                .count(),
            1
        );
        assert!(songs
            .iter()
            .filter(|song| song.song_id != "3")
            .all(|song| song.real_metadata.is_some()));
        assert!(songs.iter().any(|song| song.song_id == "3"));
        assert!(!retryable_detail_error(&AppError::Http(
            "错误：请求过于频繁".into()
        )));
    }

    enum BatchReply {
        Ready(&'static [&'static str]),
        MethodNotAllowed,
        RateLimited,
        Stalled,
    }

    struct ScriptedBatch {
        requests: std::sync::Mutex<Vec<Vec<String>>>,
        replies: Vec<BatchReply>,
    }

    #[async_trait::async_trait]
    impl SongDetailLoader for ScriptedBatch {
        fn persistent_details(&self) -> bool {
            true
        }

        fn supports_batch_details(&self) -> bool {
            true
        }

        async fn load_batch_details(
            &self,
            _: &Value,
            ids: &[String],
        ) -> AppResult<HashMap<String, AppResult<platforms::SongDetail>>> {
            let call = {
                let mut requests = self.requests.lock().unwrap();
                requests.push(ids.to_vec());
                requests.len() - 1
            };
            let ready = match &self.replies[call] {
                BatchReply::Ready(ids) => ids,
                BatchReply::MethodNotAllowed => {
                    return Err(AppError::HttpStatus {
                        status: 405,
                        retry_after: None,
                    })
                }
                BatchReply::RateLimited => {
                    return Err(AppError::HttpStatus {
                        status: 429,
                        retry_after: Some(std::time::Duration::from_secs(60)),
                    })
                }
                BatchReply::Stalled => return std::future::pending().await,
            };
            Ok(ids
                .iter()
                .filter(|id| ready.contains(&id.as_str()))
                .map(|id| {
                    (
                        id.clone(),
                        Ok(platforms::SongDetail {
                            playback_metadata: crate::model::PlaybackMetadata {
                                title: format!("Track {id}"),
                                ..Default::default()
                            },
                            name: format!("Track {id}"),
                            artist_names: vec!["Artist".into()],
                            album_pic_url: String::new(),
                            real_window_name: id.clone(),
                        }),
                    )
                })
                .collect())
        }

        async fn load_song_detail(
            &self,
            _: &Value,
            _: &str,
            _: bool,
            _: &str,
        ) -> AppResult<platforms::SongDetail> {
            panic!("batch retries should combine the missing IDs")
        }
    }

    async fn prepare_pool_fixture(
        size: usize,
        loader: &ScriptedBatch,
        deadline: Instant,
    ) -> PreparedCards {
        use crate::core::source_snapshot::{SourcePool, SourceSnapshot};
        let raw = json!({"song_ids":(1..=size).map(|id| id.to_string()).collect::<Vec<_>>()});
        let playlist =
            Playlist::from_json("NeteaseCloudMusic", SourceKind::Playlist, "source", &raw).unwrap();
        let pool = SourcePool::new(vec![Arc::new(SourceSnapshot {
            raw,
            playlist,
            fingerprint: "fixture".into(),
        })]);
        let slots = (1..=4)
            .map(|id| SongCardDto {
                song_id: id.to_string(),
                platform: "NeteaseCloudMusic".into(),
                mystery_mode: id == 4,
                ..Default::default()
            })
            .collect();
        fill_pool_slots(
            &pool,
            &batch_setting(),
            &Cache::new(),
            &HashSet::new(),
            &HashMap::new(),
            deadline,
            slots,
            loader,
            false,
            &|_| {},
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn pool_retries_only_missing_ids_and_fills_their_original_slots() {
        let loader = ScriptedBatch {
            requests: Default::default(),
            replies: vec![
                BatchReply::Ready(&["1"]),
                BatchReply::Ready(&["2"]),
                BatchReply::Ready(&["5", "6"]),
            ],
        };
        let batch = prepare_pool_fixture(
            6,
            &loader,
            Instant::now() + std::time::Duration::from_secs(5),
        )
        .await;
        assert!(batch.complete);
        assert_eq!(batch.songs[0].song_id, "1");
        assert_eq!(batch.songs[1].song_id, "2");
        assert!(batch.songs[..3].iter().all(|song| !song.mystery_mode));
        assert!(batch.songs[3].mystery_mode);
        assert_eq!(batch.songs[3].title, "???");
        assert!(batch.songs.iter().all(SongCardDto::details_ready));
        assert_eq!(
            *loader.requests.lock().unwrap(),
            [
                vec!["1", "2", "3", "4"],
                vec!["2", "3", "4"],
                vec!["5", "6"]
            ]
        );
    }

    #[tokio::test]
    async fn pool_keeps_ready_cards_at_the_timeout_or_rate_limit() {
        for reply in [
            BatchReply::Stalled,
            BatchReply::MethodNotAllowed,
            BatchReply::RateLimited,
        ] {
            let loader = ScriptedBatch {
                requests: Default::default(),
                replies: vec![BatchReply::Ready(&["1"]), reply],
            };
            let batch = prepare_pool_fixture(
                8,
                &loader,
                Instant::now() + std::time::Duration::from_millis(500),
            )
            .await;
            assert!(!batch.complete);
            assert_eq!(batch.songs.len(), 1);
            assert_eq!(batch.songs[0].song_id, "1");
            assert_eq!(batch.songs[0].title, "Track 1");
            assert_eq!(
                *loader.requests.lock().unwrap(),
                [vec!["1", "2", "3", "4"], vec!["2", "3", "4"]]
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn paced_preloads_release_song_locks_and_reuse_foreground_results() {
        let cache = Cache::new();
        let loader = ScriptedBatch {
            requests: Default::default(),
            replies: vec![
                BatchReply::Ready(&["1"]),
                BatchReply::Ready(&["2"]),
                BatchReply::Ready(&["3"]),
            ],
        };
        let fetch = async |id: &str, background| {
            let song = SongCardDto {
                platform: platforms::names::NETEASE.into(),
                song_id: id.into(),
                ..Default::default()
            };
            load_batch_canonical_details(
                &json!({}),
                &[song],
                &loader,
                Some(&cache),
                "s",
                None,
                background,
            )
            .await
        };
        let start = Instant::now();
        assert!(fetch("1", true).await["1"].is_ok());
        let pending = fetch("2", true);
        tokio::pin!(pending);
        tokio::select! {
            biased;
            _ = &mut pending => panic!("background request was not paced"),
            _ = tokio::task::yield_now() => {}
        }
        assert!(fetch("2", false).await["2"].is_ok());
        assert_eq!(Instant::now(), start);
        assert!(pending.await["2"].is_ok());
        assert!(fetch("3", true).await["3"].is_ok());
        assert_eq!(
            Instant::now() - start,
            std::time::Duration::from_millis(500)
        );
        assert_eq!(
            *loader.requests.lock().unwrap(),
            [vec!["1"], vec!["2"], vec!["3"]]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn retry_after_applies_to_misses_in_other_discovery_queues() {
        let fixture = ScriptedBatch {
            requests: Default::default(),
            replies: vec![
                BatchReply::Ready(&["1"]),
                BatchReply::RateLimited,
                BatchReply::Ready(&["2"]),
                BatchReply::Ready(&["2"]),
            ],
        };
        let cache = Cache::new();
        let hand = Cache::independent(&cache);
        let song = |id: &str| SongCardDto {
            platform: platforms::names::NETEASE.into(),
            song_id: id.into(),
            ..Default::default()
        };
        let warm = load_batch_canonical_details(
            &json!({}),
            &[song("1")],
            &fixture,
            Some(&cache),
            "s",
            None,
            false,
        )
        .await;
        assert!(warm["1"].is_ok());
        let rejected = load_batch_canonical_details(
            &json!({}),
            &[song("2")],
            &fixture,
            Some(&cache),
            "s",
            None,
            false,
        )
        .await;
        assert_eq!(
            rejected["2"].as_ref().unwrap_err().diagnostic_code(),
            "http_429"
        );
        tokio::time::advance(std::time::Duration::from_secs(59)).await;
        let cooled = load_batch_canonical_details(
            &json!({}),
            &[song("1"), song("2")],
            &fixture,
            Some(&hand),
            "t",
            None,
            false,
        )
        .await;
        assert!(cooled["1"].is_ok());
        assert_eq!(
            cooled["2"].as_ref().unwrap_err().diagnostic_code(),
            "detail_cooldown"
        );
        assert_eq!(*fixture.requests.lock().unwrap(), [vec!["1"], vec!["2"]]);
        let other = SongCardDto {
            platform: platforms::names::QQ.into(),
            ..song("2")
        };
        let qq = load_batch_canonical_details(
            &json!({}),
            &[other],
            &fixture,
            Some(&hand),
            "t",
            None,
            false,
        )
        .await;
        assert!(qq["2"].is_ok());
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        let recovered = load_batch_canonical_details(
            &json!({}),
            &[song("2")],
            &fixture,
            Some(&cache),
            "s",
            None,
            false,
        )
        .await;
        assert!(recovered["2"].is_ok());
        assert_eq!(
            *fixture.requests.lock().unwrap(),
            [vec!["1"], vec!["2"], vec!["2"], vec!["2"]]
        );
    }

    #[tokio::test]
    async fn pool_stops_after_two_refills_without_repeating_a_candidate() {
        let loader = ScriptedBatch {
            requests: Default::default(),
            replies: vec![
                BatchReply::Ready(&["1"]),
                BatchReply::Ready(&[]),
                BatchReply::Ready(&[]),
                BatchReply::Ready(&[]),
                BatchReply::Ready(&[]),
                BatchReply::Ready(&[]),
            ],
        };
        let batch = prepare_pool_fixture(
            13,
            &loader,
            Instant::now() + std::time::Duration::from_secs(5),
        )
        .await;
        assert!(!batch.complete);
        assert_eq!(batch.songs.len(), 1);
        let requests = loader.requests.lock().unwrap();
        assert_eq!(requests.len(), 6);
        assert_eq!(requests[2], requests[3]);
        assert_eq!(requests[4], requests[5]);
        assert_eq!(
            [0, 2, 4]
                .into_iter()
                .flat_map(|round| &requests[round])
                .collect::<HashSet<_>>()
                .len(),
            10
        );
    }

    #[tokio::test]
    async fn individual_detail_retry_is_bounded_and_keeps_song_identity() {
        struct SingleLoader(AtomicUsize);
        #[async_trait::async_trait]
        impl SongDetailLoader for SingleLoader {
            async fn load_song_detail(
                &self,
                _: &Value,
                id: &str,
                _: bool,
                _: &str,
            ) -> AppResult<platforms::SongDetail> {
                if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(AppError::Http("错误：网络连接超时".into()));
                }
                Ok(platforms::SongDetail {
                    playback_metadata: Default::default(),
                    name: id.into(),
                    artist_names: vec![],
                    album_pic_url: String::new(),
                    real_window_name: id.into(),
                })
            }
        }
        let loader = SingleLoader(AtomicUsize::new(0));
        let mut song = SongCardDto {
            song_id: "one".into(),
            detail_error: Some("old failure".into()),
            ..Default::default()
        };
        song = load_card(
            Some(song),
            &json!({}),
            &MusicSetting::default(),
            &loader,
            None,
            "fixture",
        )
        .await
        .unwrap();
        assert_eq!(song.song_id, "one");
        assert_eq!(song.title, "one");
        assert!(song.detail_error.is_none());
        assert_eq!(loader.0.load(Ordering::SeqCst), 2);
    }

    #[derive(Default)]
    struct InstrumentedLoader {
        active: AtomicUsize,
        peak: AtomicUsize,
        calls: AtomicUsize,
    }
    #[async_trait::async_trait]
    impl SongDetailLoader for InstrumentedLoader {
        async fn load_song_detail(
            &self,
            _source: &Value,
            song_id: &str,
            mystery_mode: bool,
            _cover: &str,
        ) -> AppResult<platforms::SongDetail> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(active, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            self.active.fetch_sub(1, Ordering::SeqCst);
            Ok(platforms::SongDetail {
                playback_metadata: Default::default(),
                name: if mystery_mode {
                    "???".into()
                } else {
                    song_id.into()
                },
                artist_names: vec!["Artist".into()],
                album_pic_url: String::new(),
                real_window_name: song_id.into(),
            })
        }
    }

    fn source(platform: &str) -> SourceConfig {
        SourceConfig {
            platform: platform.into(),
            source_id: "selected".into(),
            source_kind: "playlist".into(),
            title: String::new(),
            remark: String::new(),
            updated_at: String::new(),
            enabled: true,
        }
    }

    #[test]
    fn sampling_caps_total_and_marks_only_available_mystery_tracks() {
        let playlist = Playlist::from_json(
            "Spotify",
            SourceKind::Playlist,
            "source",
            &json!({"song_ids": (0..20).collect::<Vec<_>>() }),
        )
        .unwrap();
        let result = select_batch(&playlist, 13, true, 99).unwrap();
        assert_eq!(result.songs.len(), 15);
        assert_eq!(result.mystery_count, 2);
        assert!(result.songs[..13].iter().all(|song| !song.mystery_mode));
        assert!(result.songs[13..].iter().all(|song| song.mystery_mode));
        let result = select_batch(&playlist, 3, false, 4).unwrap();
        assert_eq!(result.songs.len(), 3);
        assert_eq!(result.mystery_count, 0);
        let small = Playlist::from_json(
            "Spotify",
            SourceKind::Playlist,
            "source",
            &json!({"song_ids": ["a", "a", "b", ""]}),
        )
        .unwrap();
        let result = select_batch(&small, 3, true, 4).unwrap();
        assert_eq!(result.songs.len(), 2);
        assert_eq!(result.mystery_count, 0);
    }

    #[test]
    fn decimal_sampling_probabilities_are_preserved_and_picks_stay_unique() {
        use rand::SeedableRng;
        let mut rng = rand::rngs::StdRng::seed_from_u64(42);
        let weights = HashMap::from([("a".into(), 1.25), ("b".into(), 1.75)]);
        let mut a_picks = 0;
        for _ in 0..10_000 {
            let picked = select_weighted_ids(&["a", "b"], 1, &weights, &mut rng).unwrap();
            a_picks += usize::from(picked[0] == "a");
        }
        // Expected a share is 1.25 / 3.0, rather than the 1 / 2 produced by
        // truncating both decimals to one. Seeded draws make this repeatable.
        assert!((3_900..4_450).contains(&a_picks), "a draws: {a_picks}");
        let picked = select_weighted_ids(&["a", "b"], 15, &weights, &mut rng).unwrap();
        assert_eq!(picked.len(), 2);
        assert_eq!(picked.iter().collect::<HashSet<_>>().len(), 2);
    }

    #[test]
    fn later_weighted_draws_use_only_the_remaining_weight() {
        use rand::SeedableRng;
        let mut rng = rand::rngs::StdRng::seed_from_u64(207);
        let weights = HashMap::from([("a".into(), 1.0), ("b".into(), 2.0), ("c".into(), 7.0)]);
        let mut second_a = 0;
        for _ in 0..20_000 {
            let picked = select_weighted_ids(&["a", "b", "c"], 2, &weights, &mut rng).unwrap();
            assert_ne!(picked[0], picked[1]);
            second_a += usize::from(picked[1] == "a");
        }
        // P(second=a) = P(first=b) * 1/8 + P(first=c) * 1/3 = 31/120.
        assert!(
            (4_800..5_550).contains(&second_a),
            "second a draws: {second_a}"
        );
    }

    #[test]
    fn direct_sampling_handles_invalid_weights_without_zero_probability_or_panics() {
        let playlist = Playlist::from_json(
            "Spotify",
            SourceKind::Playlist,
            "source",
            &json!({"song_ids":["a","b","c","d","e","f","a",""]}),
        )
        .unwrap();
        let weights = HashMap::from([
            ("a".into(), f64::NAN),
            ("b".into(), f64::INFINITY),
            ("c".into(), f64::NEG_INFINITY),
            ("d".into(), 0.0),
            ("e".into(), -0.5),
            ("f".into(), f64::MAX),
        ]);
        let result =
            select_batch_weighted(&playlist, 15, false, 0, &HashSet::new(), &weights).unwrap();
        assert_eq!(result.songs.len(), 6);
        assert_eq!(
            result
                .songs
                .iter()
                .map(|song| &song.song_id)
                .collect::<HashSet<_>>()
                .len(),
            6
        );
        let excluded = HashSet::from(["f".into()]);
        let result = select_batch_weighted(&playlist, 15, false, 0, &excluded, &weights).unwrap();
        assert_eq!(result.songs.len(), 5);
        assert!(result.songs.iter().all(|song| song.song_id != "f"));
    }

    #[tokio::test]
    async fn snapshot_batches_keep_first_duplicate_and_per_song_errors() {
        let raw = json!({
            "song_ids": ["known", "late", "broken", "missing"],
            "tracks_info": [
                {"id":"known","name":"Original","artists":["Artist"],"cover_url":"https://example.invalid/cover"},
                {"id":"known","name":"Duplicate"},
                {"id":"broken","name":" "},
                {"id":"late","name":"Late","artists":["Author"]}
            ]
        });
        let settings = MusicSetting {
            normal_song_count: 3,
            mystery_song_count: 1,
            ..Default::default()
        };
        for platform in ["KuwoMusic", "QishuiMusic", "YouTube", "Bilibili", "Niconico"] {
            let songs = load_one_batch(&raw, &source(platform), &settings)
                .await
                .unwrap();
            assert_eq!(songs.len(), 4);
            assert!(songs[3].mystery_mode);
            assert_eq!(songs[3].title, "???");
            let known = songs.iter().find(|song| song.song_id == "known").unwrap();
            assert_eq!(known.real_metadata.as_ref().unwrap().title, "Original");
            assert_eq!(
                known.real_cover_url.as_deref(),
                Some("https://example.invalid/cover")
            );
            let late = songs.iter().find(|song| song.song_id == "late").unwrap();
            assert_eq!(late.real_metadata.as_ref().unwrap().title, "Late");
            for id in ["broken", "missing"] {
                assert!(songs
                    .iter()
                    .find(|song| song.song_id == id)
                    .unwrap()
                    .detail_error
                    .is_some());
            }
        }
    }

    #[tokio::test]
    async fn spotify_batch_uses_only_supplied_source_and_keeps_fallback_card() {
        let raw = json!({"song_ids":["known", "missing"], "tracks_info":[{"id":"known", "name":"Current source", "artists":["Artist"], "coverUrl":"https://example.invalid/cover"}]});
        let setting = MusicSetting {
            normal_song_count: 2,
            mystery_songs_enabled: false,
            ..Default::default()
        };
        let songs = load_one_batch(&raw, &source("Spotify"), &setting)
            .await
            .unwrap();
        let known = songs.iter().find(|song| song.song_id == "known").unwrap();
        assert_eq!(known.title, "Current source");
        assert_eq!(known.artist_names, ["Artist"]);
        assert!(known.detail_error.is_none());
        assert_eq!(known.source_id, "selected");
        let missing = songs.iter().find(|song| song.song_id == "missing").unwrap();
        assert_eq!(missing.title, "歌曲 missing");
        assert!(missing.detail_error.is_some());
    }

    #[tokio::test]
    async fn mystery_cover_and_kugou_filename_survive_batch_assembly() {
        let raw = json!({"song_ids":["A", "B"],"songs_info":[{"hash":"a","filename":"Artist - First","coverURL":"https://example.invalid/one"},{"hash":"b","filename":"Artist - Second","coverURL":"https://example.invalid/two"}]});
        let setting = MusicSetting {
            normal_song_count: 1,
            mystery_song_count: 1,
            ..Default::default()
        };
        let songs = load_one_batch(&raw, &source("KugouMusic"), &setting)
            .await
            .unwrap();
        assert_eq!(songs.len(), 2);
        assert!(!songs[0].mystery_mode);
        assert_eq!(songs[1].title, "???");
        assert_eq!(songs[1].album_pic_url, "");
        assert!(songs
            .iter()
            .all(|song| song.filename.starts_with("Artist - ")));
        let custom = MusicSetting {
            mystery_cover: "C:/covers/question.png".into(),
            ..setting
        };
        assert_eq!(
            load_one_batch(&raw, &source("KugouMusic"), &custom)
                .await
                .unwrap()[1]
                .album_pic_url,
            "C:/covers/question.png"
        );
    }

    #[tokio::test]
    async fn details_run_four_at_a_time_and_keep_mystery_tracks_at_the_end() {
        let loader = InstrumentedLoader::default();
        let setting = MusicSetting {
            normal_song_count: 10,
            mystery_song_count: 5,
            ..Default::default()
        };
        let songs = load_one_batch_with_loader(
            &json!({"song_ids":(0..15).collect::<Vec<_>>()}),
            &source("Spotify"),
            &setting,
            &loader,
        )
        .await
        .unwrap();
        assert_eq!(loader.calls.load(Ordering::SeqCst), 15);
        assert_eq!(loader.peak.load(Ordering::SeqCst), 4);
        assert_eq!(loader.active.load(Ordering::SeqCst), 0);
        assert_eq!(songs.len(), 15);
        assert!(songs[..10]
            .iter()
            .all(|song| !song.mystery_mode && song.title == song.song_id));
        assert!(songs[10..]
            .iter()
            .all(|song| song.mystery_mode && song.title == "???"));
    }

    #[tokio::test]
    async fn canonical_detail_cache_reuses_mystery_details_but_separates_source_snapshots() {
        let loader = InstrumentedLoader::default();
        let cache = Cache::new();
        let setting = MusicSetting {
            normal_song_count: 1,
            mystery_songs_enabled: false,
            ..Default::default()
        };
        let source = source("Spotify");
        let raw = json!({"song_ids":["a"], "version":1});
        for _ in 0..2 {
            load_batch(
                &raw,
                &source,
                &setting,
                &loader,
                Some(&cache),
                &HashSet::new(),
                &HashMap::new(),
            )
            .await
            .unwrap();
        }
        assert_eq!(loader.calls.load(Ordering::SeqCst), 1);
        let raw = json!({"song_ids":["a"], "version":2});
        let normal = load_batch(
            &raw,
            &source,
            &setting,
            &loader,
            Some(&cache),
            &HashSet::new(),
            &HashMap::new(),
        )
        .await
        .unwrap()
        .remove(0);
        assert_eq!(loader.calls.load(Ordering::SeqCst), 2);
        let snapshot = format!("{:x}", md5::compute(serde_json::to_vec(&raw).unwrap()));
        let mystery = SongCardDto {
            mystery_mode: true,
            ..normal
        };
        assert_eq!(
            load_card(
                Some(mystery),
                &raw,
                &setting,
                &loader,
                Some(&cache),
                &snapshot
            )
            .await
            .unwrap()
            .title,
            "???"
        );
        assert_eq!(loader.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn simultaneous_foreground_and_preload_share_identical_detail_requests() {
        let loader = InstrumentedLoader::default();
        let cache = Cache::new();
        let setting = MusicSetting {
            normal_song_count: 1,
            mystery_songs_enabled: false,
            ..Default::default()
        };
        let raw = json!({"song_ids":["a"]});
        let source = source("Spotify");
        let excluded = HashSet::new();
        let weights = HashMap::new();
        let (a, b) = tokio::join!(
            load_batch(
                &raw,
                &source,
                &setting,
                &loader,
                Some(&cache),
                &excluded,
                &weights
            ),
            load_batch(
                &raw,
                &source,
                &setting,
                &loader,
                Some(&cache),
                &excluded,
                &weights
            ),
        );
        assert_eq!(a.unwrap(), b.unwrap());
        assert_eq!(loader.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn excluding_recent_songs_keeps_batch_limits_and_reports_exhausted_sources() {
        let playlist = Playlist::from_json(
            "Spotify",
            SourceKind::Playlist,
            "source",
            &json!({"song_ids":["a","b","c","c"]}),
        )
        .unwrap();
        let excluded = HashSet::from(["a".into(), "b".into()]);
        let result = select_batch_excluding(&playlist, 3, true, 1, &excluded).unwrap();
        assert_eq!(result.songs.len(), 1);
        assert_eq!(result.songs[0].song_id, "c");
        assert_eq!(result.total_song_count, 4);
        let all = HashSet::from(["a".into(), "b".into(), "c".into()]);
        assert!(
            matches!(select_batch_excluding(&playlist, 3, true, 1, &all), Err(AppError::Platform(message)) if message.contains("歌单没有可发现的歌曲"))
        );
    }
}
