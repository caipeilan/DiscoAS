//! Discovery lifecycle shared by the desktop application and headless callers.
//! All persistent paths are supplied by the caller; this module has no window or IPC dependency.
use crate::{
    core::{
        cache::Cache,
        discover::{
            exclude_uncached, load_pool_batch, load_snapshot_card, select_batch_weighted,
            PreparedCards,
        },
        playlist::SourceKind,
        source_snapshot::{SourcePool, SourceSnapshot},
    },
    hand::{HandStore, StoredHandCard},
    history::{HistoryEntry, HistorySnapshot, HistoryStore},
    image_cache::{
        history_source_cover, history_thumbnail, library_key, prepare_batch_covers_until,
        prepare_song_cover, read_library_cover_cached, save_history_thumbnails, save_library_covers,
        stored_history_source, HistoryThumbnailEncoder, HistoryThumbnailWrite,
    },
    model::{
        CanonicalSongMetadata, DiscoveryStateDto, HistoryCoverDto, HistoryIdentity,
        HistoryMutationDto, PlaySongArgs, SongCardDto,
    },
    settings::music_setting::{
        DiscoveryWeightingMode, HistoryExclusion, MusicSetting, SourceConfig, MAX_PRELOAD_BATCHES,
    },
    storage::LibraryStore,
};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::time::Instant;

pub const BATCH_PREPARATION_TIMEOUT: Duration = Duration::from_secs(45);
pub const DISCOVERY_CANCELLED: &str = "发现已取消";
const PRELOADED_COVERS_IN_MEMORY: usize = 5;

/// Whether selecting a batch changed the currently presented songs.
pub struct DiscoveryBatch {
    pub songs: Vec<SongCardDto>,
    pub newly_selected: bool,
    pub state: DiscoveryStateDto,
}

/// Captured under the operation lock; its immutable source can be prepared off-lock.
pub struct ReplacementTicket {
    epoch: u64,
    generation: u64,
    cancel_version: u64,
    index: usize,
    original: PlaySongArgs,
    setting: MusicSetting,
    source_data: Arc<SourceSnapshot>,
    candidate: SongCardDto,
}
pub struct PreparedReplacement {
    ticket: ReplacementTicket,
    song: SongCardDto,
}

/// Diagnostic fields are separate from the short error shown in the app.
pub struct ReplacementFailure {
    pub platform: String,
    pub candidate_id: String,
    pub code: String,
    pub message: String,
}

struct SamplingInputs {
    source: SourceConfig,
    snapshot: Arc<SourcePool>,
    excluded: HashSet<String>,
    weights: HashMap<String, f64>,
}

struct PreparedHistoryCover {
    row: HistoryEntry,
    detail: Option<crate::platforms::SongDetail>,
    bytes: Option<Arc<[u8]>>,
    data: Option<Arc<str>>,
    thumbnail: Option<HistoryThumbnailWrite>,
}
impl SamplingInputs {
    fn remaining(&self) -> u32 {
        self.snapshot
            .playlist()
            .song_ids
            .iter()
            .filter(|id| !id.is_empty() && !self.excluded.contains(*id))
            .collect::<HashSet<_>>()
            .len()
            .min(u32::MAX as usize) as u32
    }
}

/// Ranked mode ranks by recent activity; `Off` keeps the hard window empty and
/// starts the soft band at the newest song.
fn ranked_scope(setting: &MusicSetting) -> (HistoryExclusion, u32) {
    if setting.recent_exclusion_mode == HistoryExclusion::Off {
        (HistoryExclusion::Discovered, 0)
    } else {
        (setting.recent_exclusion_mode, setting.recent_exclusion_limit)
    }
}

#[derive(Clone)]
pub struct DiscoveryService {
    store: LibraryStore,
    cache: Arc<Cache>,
    history: HistoryStore,
    hand_discovery: bool,
    detail_log: Option<Arc<DetailLog>>,
}

type DetailLog = dyn Fn(&str, &str, &str) + Send + Sync;

impl DiscoveryService {
    /// `user_data` is the existing data root, not its parent configuration directory.
    pub fn new(user_data: impl AsRef<Path>, cache: Arc<Cache>) -> Self {
        Self {
            store: LibraryStore::new(user_data.as_ref().to_path_buf()),
            cache,
            history: HistoryStore::new(user_data.as_ref()),
            hand_discovery: false,
            detail_log: None,
        }
    }

    pub fn for_hand(user_data: impl AsRef<Path>, cache: Arc<Cache>) -> Self {
        Self {
            hand_discovery: true,
            ..Self::new(user_data, cache)
        }
    }

    pub fn with_detail_log(
        mut self,
        log: impl Fn(&str, &str, &str) + Send + Sync + 'static,
    ) -> Self {
        self.detail_log = Some(Arc::new(log));
        self
    }

    fn settings(&self) -> Result<MusicSetting, String> {
        let mut setting =
            MusicSetting::load_from_path(&self.store.root().join("settings/music_setting.json"))
                .map_err(|error| error.to_string())?;
        if self.hand_discovery {
            if !setting.hand_discovery.enabled {
                return Err("错误：手牌中发现未开启".into());
            }
            setting.hand.keep_discovery_open = true;
            setting.refresh_on_cancel = true;
        }
        Ok(setting)
    }

    fn excluded_song_ids(
        &self,
        setting: &MusicSetting,
        platform: &str,
    ) -> Result<HashSet<String>, String> {
        let ranked = setting.weighting_mode() == DiscoveryWeightingMode::Ranked;
        let (mode, limit) = if ranked {
            ranked_scope(setting)
        } else {
            (setting.recent_exclusion_mode, setting.recent_exclusion_limit)
        };
        let mut ids = if mode == HistoryExclusion::Off || limit == 0 {
            HashSet::new()
        } else {
            let history = self.history.load().map_err(|error| error.to_string())?;
            history.exclusion_ids(platform, mode, limit, ranked)
        };
        if setting.hand.enabled {
            ids.extend(HandStore::new(self.store.root()).held_ids(platform)?);
        }
        Ok(ids)
    }

    /// The caller holds operation through persistence and its desktop notifications.
    pub async fn collect_hand_card(
        &self,
        args: &PlaySongArgs,
        epoch: u64,
    ) -> Result<StoredHandCard, String> {
        let setting = self.settings()?;
        if !setting.hand.enabled {
            return Err("错误：手牌模式未开启".into());
        }
        if epoch != self.cache.current_batch_epoch() {
            return Err("歌曲来源已改变，请重新发现歌曲".into());
        }
        self.playback_target(args).await?;
        let song = self
            .cache
            .current_batch
            .lock()
            .await
            .as_ref()
            .and_then(|batch| batch.iter().find(|s| matches_identity(s, args)))
            .cloned()
            .ok_or("歌曲来源已改变，请重新发现歌曲")?;
        let store = HandStore::new(self.store.root());
        let card = store.add(song, &setting.hand)?;
        if let Err(error) = self.record_selection(args).await {
            store.remove(&card.id)?;
            return Err(error);
        }
        self.sync_hand_exclusions().await?;
        if !setting.hand.keep_discovery_open {
            self.cache.release_current_batch().await;
        }
        Ok(card)
    }

    /// Use normal sampling and cover preparation without consuming a discovery batch.
    pub async fn prepare_stoke(&self, settings: &MusicSetting, count: u32) -> Result<Vec<SongCardDto>, String> {
        if !settings.hand.enabled || !settings.hand.stoke || count == 0 || count > settings.hand.capacity as u32 {
            return Err("错误：无法使用添柴".into());
        }
        let mut draw = settings.clone();
        let mystery = if draw.mystery_songs_enabled { draw.mystery_song_count.min(count) } else { 0 };
        draw.normal_song_count = count - mystery;
        draw.mystery_song_count = mystery;
        let (songs, _) = self.prepare(&draw).await?;
        if songs.len() != count as usize {
            return Err("错误：可用歌曲不足，无法更换手牌".into());
        }
        for args in play_args(&songs) {
            crate::platforms::build_scheme_url(&args).map_err(|error| error.to_string())?;
        }
        Ok(songs)
    }

    /// Caller holds the operation lock and has revalidated the active settings.
    pub async fn commit_stoke(&self, settings: &MusicSetting, ids: &[String], songs: Vec<SongCardDto>) -> Result<(), String> {
        let platform = settings.active_platform().ok_or("请先启用一个歌单")?;
        if !settings.hand.enabled || !settings.hand.stoke || self.settings()? != *settings {
            return Err("错误：手牌已改变".into());
        }
        let store = HandStore::new(self.store.root());
        let batch = history_cards(&songs);
        if batch.len() != ids.len() {
            return Err("错误：可用歌曲不足，无法更换手牌".into());
        }
        self.save_history_covers(&batch).await?;
        let original = store.replace_platform(platform, ids, songs, &settings.hand)?;
        let selected: Vec<_> = batch.iter().collect();
        let snapshot = match self.history.record_batch(&batch, true, &selected) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                store.save(&original)?;
                return Err(error.to_string());
            }
        };
        self.cache.weights_changed();
        self.exclude_history_preloads(settings, platform, Some(&snapshot)).await
    }

    pub async fn sync_hand_exclusions(&self) -> Result<(), String> {
        let setting = self.settings()?;
        if setting.hand.enabled {
            let held = HandStore::new(self.store.root())
                .load()?
                .cards
                .into_iter()
                .map(|c| (c.song.platform, c.song.song_id))
                .collect();
            self.cache.exclude_held_songs(&held).await;
        } else {
            self.cache.reset_preloads("hand_disabled").await;
        }
        Ok(())
    }

    async fn prepare(&self, setting: &MusicSetting) -> Result<(Vec<SongCardDto>, u32), String> {
        let inputs = self.sampling_inputs(setting)?;
        let remaining = inputs.remaining();
        let songs = self
            .prepare_inputs(setting, BATCH_PREPARATION_TIMEOUT, inputs)
            .await?;
        Ok((songs, remaining))
    }

    #[cfg(test)]
    async fn prepare_with_timeout(
        &self,
        setting: &MusicSetting,
        deadline: Duration,
    ) -> Result<Vec<SongCardDto>, String> {
        self.prepare_inputs(setting, deadline, self.sampling_inputs(setting)?)
            .await
    }

    fn source_snapshot(
        &self,
        setting: &MusicSetting,
    ) -> Result<(SourceConfig, Arc<SourcePool>), String> {
        let mut sources: Vec<_> = setting.enabled_sources().collect();
        if sources.is_empty() {
            return Err("请先导入并启用一个歌单或专辑".into());
        }
        // List order and stars affect presentation only. A repeated song keeps its source.
        sources.sort_by(|left, right| (&left.source_kind, &left.source_id).cmp(&(&right.source_kind, &right.source_id)));
        let identities = sources.iter().map(|source| {
            Ok((source.platform.as_str(), source.source_id.as_str(), SourceKind::parse(&source.source_kind)?))
        }).collect::<crate::AppResult<Vec<_>>>().map_err(|error| error.to_string())?;
        let snapshot = self
            .cache
            .source_pool(&self.store, &identities)
            .map_err(|_| "本地歌单缓存不可用，请到歌单页更新此歌单".to_string())?;
        let playlist = snapshot.playlist();
        let source = sources.into_iter().find(|source| {
            source.source_id == playlist.source_id && source.source_kind == playlist.source_kind.as_str()
        }).ok_or("歌曲来源已改变，请重新发现歌曲")?;
        Ok((source.clone(), snapshot))
    }

    pub fn active_song_count(&self, setting: &MusicSetting) -> Result<usize, String> {
        if setting.active_platform().is_none() {
            return Ok(0);
        }
        let (_, snapshot) = self.source_snapshot(setting)?;
        Ok(snapshot.song_count)
    }

    pub async fn resolve_hand_track(&self, setting: &MusicSetting, input: &str) -> Result<SongCardDto, String> {
        use crate::platforms::track_input::{parse_track_id, resolve_track};
        let (_, pool) = self.source_snapshot(setting)?;
        let platform = &pool.playlist().platform;
        let index = parse_track_id(platform, input).ok().map(|id| pool.owner_index(&id)).unwrap_or(0);
        let source = &pool.sources[index];
        if platform == crate::platforms::names::LOCAL {
            for other in &pool.sources {
                if let Ok(song) = resolve_track(platform, input, &other.raw, &other.playlist.source_id, other.playlist.source_kind.as_str()).await {
                    return Ok(song);
                }
            }
        }
        resolve_track(platform, input, &source.raw, &source.playlist.source_id, source.playlist.source_kind.as_str())
            .await.map_err(|error| error.to_string())
    }

    fn sampling_inputs(&self, setting: &MusicSetting) -> Result<SamplingInputs, String> {
        let (source, snapshot) = self.source_snapshot(setting)?;
        let mode = setting.weighting_mode();
        let history = if (setting.recent_exclusion_mode != HistoryExclusion::Off
            && setting.recent_exclusion_limit > 0)
            || mode != DiscoveryWeightingMode::None
        {
            self.history.load().map_err(|error| error.to_string())?
        } else {
            Default::default()
        };
        let ranked = mode == DiscoveryWeightingMode::Ranked;
        let (rank_mode, limit) = if ranked {
            ranked_scope(setting)
        } else {
            (setting.recent_exclusion_mode, setting.recent_exclusion_limit)
        };
        let (mut excluded, weights) = match mode {
            DiscoveryWeightingMode::Rotation => (
                history.excluded_song_ids(&source.platform, rank_mode, limit),
                history.weighting.rotation_weights(&source.platform, &snapshot.playlist().song_ids,
                    (setting.normal_song_count + if setting.mystery_songs_enabled { setting.mystery_song_count } else { 0 }) as usize),
            ),
            DiscoveryWeightingMode::Ranked => history.ranked_weights(
                &source.platform,
                rank_mode,
                limit,
                &setting.ranked_weighting,
                &snapshot.playlist().song_ids,
            ),
            DiscoveryWeightingMode::Traditional => (
                history.excluded_song_ids(&source.platform, rank_mode, limit),
                history
                    .weighting
                    .weights(
                        &source.platform,
                        &snapshot.playlist().song_ids,
                        &setting.discovery_weighting,
                    )
                    .map_err(|error| error.to_string())?,
            ),
            DiscoveryWeightingMode::None => (
                history.excluded_song_ids(&source.platform, rank_mode, limit),
                HashMap::new(),
            ),
        };
        if setting.hand.enabled {
            excluded.extend(HandStore::new(self.store.root()).held_ids(&source.platform)?);
        }
        Ok(SamplingInputs {
            source,
            snapshot,
            excluded,
            weights,
        })
    }

    /// Read the current sampling weights using the same inputs as discovery.
    pub fn inspect_weighting(&self, ids: Option<&[String]>) -> Result<serde_json::Value, String> {
        let setting=MusicSetting::load_from_path(&self.store.root().join("settings/music_setting.json")).map_err(|e|e.to_string())?;
        let inputs=self.sampling_inputs(&setting)?;
        let round=self.history.load().map_err(|e|e.to_string())?.weighting.round(&inputs.source.platform);
        let rows=inputs.snapshot.playlist().song_ids.iter().filter(|id|ids.is_none_or(|wanted|wanted.contains(id)))
            .map(|id|serde_json::json!({"songId":id,"weight":inputs.weights.get(id).copied().unwrap_or(1.0),"excluded":inputs.excluded.contains(id)})).collect::<Vec<_>>();
        Ok(serde_json::json!({"source":inputs.source,"mode":setting.weighting_mode(),"round":round,"remainingSongs":inputs.remaining(),"songs":rows}))
    }

    async fn prepare_inputs(
        &self,
        setting: &MusicSetting,
        deadline: Duration,
        inputs: SamplingInputs,
    ) -> Result<Vec<SongCardDto>, String> {
        self.prepare_parts(
            setting,
            deadline,
            &inputs.snapshot,
            &inputs.excluded,
            &inputs.weights,
            None,
            "preview",
        )
        .await
        .map(|batch| batch.songs)
    }

    /// One captured source pool, exclusion set and weight map can serve the queue
    /// check, several preloaded batches and their status in one operation.
    fn prepare_parts<'a>(
        &'a self,
        setting: &'a MusicSetting,
        deadline: Duration,
        snapshot: &'a SourcePool,
        excluded: &'a HashSet<String>,
        weights: &'a HashMap<String, f64>,
        existing: Option<Vec<SongCardDto>>,
        stage: &'a str,
    ) -> impl Future<Output = Result<PreparedCards, String>> + Send + 'a {
        // Keep preparation's network futures off the invoke stack, even for a cached draw.
        Box::pin(async move {
            let deadline = Instant::now() + deadline;
            let result = load_pool_batch(
                snapshot,
                setting,
                &self.cache,
                excluded,
                weights,
                deadline,
                existing,
                stage == "preload",
                &|code| {
                    if let Some(log) = &self.detail_log {
                        log(stage, &snapshot.playlist().platform, code);
                    }
                },
            )
            .await;
            self.cache
                .trace_queue(stage, self.cache.batch_count().await);
            let mut batch = result.map_err(|error| match error {
                crate::error::AppError::Json(_) => {
                    "本地歌单缓存不可用，请到歌单页更新此歌单".into()
                }
                crate::error::AppError::Platform(message) => message,
                other => other.to_string(),
            })?;
            batch.complete &=
                prepare_batch_covers_until(&self.cache, &mut batch.songs, Some(deadline)).await;
            for song in &batch.songs {
                if let Some(url) = song
                    .real_cover_url
                    .as_ref()
                    .filter(|url| **url != song.album_pic_url)
                {
                    if tokio::time::timeout_at(deadline, prepare_song_cover(&self.cache, url))
                        .await
                        .is_err()
                    {
                        batch.complete = false;
                        break;
                    }
                }
            }
            Ok(batch)
        })
    }

    /// Recover older prepared data through the same retry and refill used by a new draw.
    async fn repair_failed_batch(
        &self,
        setting: &MusicSetting,
        inputs: &SamplingInputs,
        mut songs: Vec<SongCardDto>,
    ) -> Result<Vec<SongCardDto>, String> {
        if songs.iter().all(SongCardDto::details_ready) {
            if songs.iter().any(|song| {
                !song.album_pic_url.is_empty()
                    && song.cover_data_uri.is_none()
                    && song.cover_error.is_none()
            }) {
                Box::pin(prepare_batch_covers_until(
                    &self.cache,
                    &mut songs,
                    Some(Instant::now() + BATCH_PREPARATION_TIMEOUT),
                ))
                .await;
            }
            return Ok(songs);
        }
        let mut excluded = inputs.excluded.clone();
        excluded.extend(
            self.cache
                .discovery_session
                .lock()
                .await
                .replaced_song_ids
                .iter()
                .cloned(),
        );
        if setting.deduplicate_preloaded_batches {
            excluded.extend(self.cache.reserved_song_ids(&inputs.source.platform).await);
        }
        self.prepare_parts(
            setting,
            BATCH_PREPARATION_TIMEOUT,
            &inputs.snapshot,
            &excluded,
            &inputs.weights,
            Some(songs),
            "discover",
        )
        .await
        .map(|batch| batch.songs)
    }

    /// Select a prepared batch, or preserve the currently presented batch.
    pub async fn discover(&self, force: bool) -> Result<DiscoveryBatch, String> {
        let cancel_version = self.cache.discovery_cancel_version();
        let guard = self.cache.operation.lock().await;
        self.discover_in_operation_at(force, cancel_version, &guard)
            .await
    }

    /// For hosts that must notify observers before releasing `Cache::operation`.
    /// The guard must belong to this service's cache and remain held during notification.
    pub async fn discover_in_operation(
        &self,
        force: bool,
        guard: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<DiscoveryBatch, String> {
        self.discover_in_operation_at(force, self.cache.discovery_cancel_version(), guard)
            .await
    }

    /// Use the version captured before waiting for the operation lock.
    pub async fn discover_in_operation_at(
        &self,
        force: bool,
        cancel_version: u64,
        _guard: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<DiscoveryBatch, String> {
        if self.cache.discovery_cancel_version() != cancel_version {
            return Err(DISCOVERY_CANCELLED.into());
        }
        // One settings read and one sampling capture serve the current-batch
        // check, the fallback preparation and the published status.
        let setting = self.settings()?;
        let inputs = self.sampling_inputs(&setting)?;
        let remaining = inputs.remaining();

        if !force {
            let current = self.cache.current_batch.lock().await.clone();
            if let Some(songs) = current {
                let (songs, newly_selected) = if songs.iter().any(|song| !song.details_ready()) {
                    let original = play_args(&songs);
                    let repaired = match self
                        .while_discovering(
                            cancel_version,
                            self.repair_failed_batch(&setting, &inputs, songs),
                        )
                        .await
                    {
                        Ok(repaired) => repaired,
                        Err(error) => {
                            self.cache.release_current_batch().await;
                            return Err(error);
                        }
                    };
                    let changed = repaired.len() != original.len()
                        || repaired
                            .iter()
                            .zip(&original)
                            .any(|(song, args)| !matches_identity(song, args));
                    if changed {
                        self.cache.restore_current_batch(repaired.clone()).await;
                    } else {
                        self.cache
                            .update_current_batch_metadata(repaired.clone())
                            .await;
                    }
                    (repaired, changed)
                } else {
                    (songs, false)
                };
                let state = self
                    .status_for(&setting, remaining)
                    .await
                    .with_songs(songs.clone());
                return Ok(DiscoveryBatch {
                    songs,
                    newly_selected,
                    state,
                });
            }
        } else {
            self.cache.release_current_batch().await;
        }
        let mut restored = false;
        let songs = loop {
            match self.cache.pop_batch().await {
                Some(batch) => {
                    let returned = self.cache.take_requeued_marker(&batch).await;
                    if returned && force {
                        self.cache
                            .trace_queue("skip_returned", self.cache.batch_count().await);
                        continue;
                    }
                    if returned
                        || batch
                            .iter()
                            .all(|song| !inputs.excluded.contains(&song.song_id))
                    {
                        restored = returned;
                        let reusable = returned.then(|| batch.clone());
                        match self
                            .while_discovering(
                                cancel_version,
                                self.repair_failed_batch(&setting, &inputs, batch),
                            )
                            .await
                        {
                            Ok(batch) => break batch,
                            Err(error) => {
                                if let Some(batch) = reusable {
                                    self.cache.restore_cancelled_batch(batch).await;
                                }
                                return Err(error);
                            }
                        }
                    } else {
                        self.cache
                            .trace_queue("skip_excluded", self.cache.batch_count().await);
                    }
                }
                None => {
                    break self
                        .while_discovering(
                            cancel_version,
                            self.prepare_parts(
                                &setting,
                                BATCH_PREPARATION_TIMEOUT,
                                &inputs.snapshot,
                                &inputs.excluded,
                                &inputs.weights,
                                None,
                                "discover",
                            ),
                        )
                        .await?
                        .songs;
                }
            }
        };
        if restored {
            self.cache.restore_current_batch(songs.clone()).await;
        } else {
            self.cache.set_current_batch(songs.clone()).await;
        }
        let state = self
            .status_for(&setting, remaining)
            .await
            .with_songs(songs.clone());
        Ok(DiscoveryBatch {
            songs,
            newly_selected: true,
            state,
        })
    }

    async fn while_discovering<T>(
        &self,
        version: u64,
        task: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        tokio::select! {
            biased;
            _ = self.cache.discovery_cancelled(version) => Err(DISCOVERY_CANCELLED.into()),
            result = task => result,
        }
    }

    /// Fill the configured queue. Calls share one worker and reject obsolete generations.
    pub async fn preload(&self) -> Result<(), String> {
        self.preload_at(self.cache.discovery_cancel_version()).await
    }

    pub async fn preload_at(&self, cancel_version: u64) -> Result<(), String> {
        if cancel_version != self.cache.discovery_cancel_version() {
            return Ok(());
        }
        let Some(_worker) = self.cache.try_preload_guard() else {
            return Ok(());
        };
        self.fill_preload(cancel_version).await
    }

    async fn fill_preload(&self, cancel_version: u64) -> Result<(), String> {
        // Hard changes interrupt the current preparation. Soft weight updates
        // only refresh sampling inputs before the next draw.
        let mut generation = self.cache.generation();
        let mut revision = self.cache.weights_revision();
        let mut setting = self.settings()?;
        let mut inputs = self.sampling_inputs(&setting)?;
        let mut dedup_plan: Option<(HashSet<String>, usize)> = None;
        let mut dedup_excluded: Option<HashSet<String>> = None;
        loop {
            // Foreground operations get the first chance to use newly available slots.
            tokio::select! {
                biased;
                _ = self.cache.discovery_cancelled(cancel_version) => return Ok(()),
                guard = self.cache.operation.lock() => drop(guard),
            }
            if self.cache.generation() != generation || revision != self.cache.weights_revision() {
                generation = self.cache.generation();
                revision = self.cache.weights_revision();
                setting = self.settings()?;
                inputs = self.sampling_inputs(&setting)?;
                dedup_plan = None;
                dedup_excluded = None;
            }
            if setting.preload_batch_count == 0
                || setting.sources.iter().all(|source| !source.enabled)
                || self.cache.batch_count().await
                    >= setting.preload_batch_count.min(MAX_PRELOAD_BATCHES) as usize
            {
                return Ok(());
            }
            let excluded: &HashSet<String> = if setting.deduplicate_preloaded_batches {
                if dedup_plan.is_none() {
                    let eligible: HashSet<_> = inputs
                        .snapshot
                        .playlist()
                        .song_ids
                        .iter()
                        .filter(|id| !id.is_empty() && !inputs.excluded.contains(*id))
                        .cloned()
                        .collect();
                    let target = (setting.normal_song_count.clamp(1, 15)
                        + if setting.mystery_songs_enabled {
                            setting
                                .mystery_song_count
                                .min(15 - setting.normal_song_count.clamp(1, 15))
                        } else {
                            0
                        }) as usize;
                    dedup_plan = Some((eligible, target));
                }
                let (eligible, target) = dedup_plan.as_ref().expect("dedup plan");
                let target = *target;
                let reserved = self.cache.reserved_song_ids(&inputs.source.platform).await;
                if eligible.is_empty()
                    || eligible.difference(&reserved).count() < target.min(eligible.len())
                {
                    return Ok(());
                }
                let extended = dedup_excluded.get_or_insert_with(|| inputs.excluded.clone());
                extended.extend(reserved);
                extended
            } else {
                &inputs.excluded
            };
            let prepared = tokio::select! {
                biased;
                _ = self.cache.discovery_cancelled(cancel_version) => return Ok(()),
                _ = self.cache.generation_changed(generation) => continue,
                prepared = self.prepare_parts(
                    &setting,
                    BATCH_PREPARATION_TIMEOUT,
                    &inputs.snapshot,
                    excluded,
                    &inputs.weights,
                    None,
                    "preload",
                ) => prepared,
            };
            match prepared {
                Ok(mut batch) => {
                    if cancel_version != self.cache.discovery_cancel_version() {
                        return Ok(());
                    }
                    if !batch.complete {
                        self.cache
                            .trace_queue("reject_incomplete", self.cache.batch_count().await);
                        return Err("预加载未能准备完整批次".into());
                    }
                    if self.cache.batch_count().await >= PRELOADED_COVERS_IN_MEMORY {
                        crate::image_cache::release_disk_backed_covers(
                            &self.cache,
                            &mut batch.songs,
                        );
                    }
                    self.cache
                        .push_if_current_with_dedup(
                            generation,
                            batch.songs,
                            setting.deduplicate_preloaded_batches,
                        )
                        .await;
                }
                Err(_) if self.cache.generation() != generation => continue,
                Err(error) => return Err(error),
            }
        }
    }

    fn remaining_for(&self, setting: &MusicSetting) -> Result<u32, String> {
        if !setting.sources.iter().any(|source| source.enabled) {
            return Ok(0);
        }
        let (source, snapshot) = self.source_snapshot(setting)?;
        let excluded = self.excluded_song_ids(setting, &source.platform)?;
        Ok(snapshot
            .playlist()
            .song_ids
            .iter()
            .filter(|id| !id.is_empty() && !excluded.contains(id.as_str()))
            .collect::<HashSet<_>>()
            .len()
            .min(u32::MAX as usize) as u32)
    }

    pub async fn get_status(&self) -> Result<crate::model::DiscoveryStatusDto, String> {
        let setting = self.settings()?;
        Ok(self
            .status_for(&setting, self.remaining_for(&setting)?)
            .await)
    }

    async fn status_for(
        &self,
        setting: &MusicSetting,
        remaining: u32,
    ) -> crate::model::DiscoveryStatusDto {
        let used = self.cache.discovery_session.lock().await.replacement_used;
        crate::model::DiscoveryStatusDto {
            batch_epoch: self.cache.current_batch_epoch(),
            remaining_songs: remaining,
            replacements_remaining: setting.replacement_limit.saturating_sub(used),
            exclusion_enabled: setting.recent_exclusion_mode != HistoryExclusion::Off
                && setting.recent_exclusion_limit > 0
                || setting.hand.enabled,
            replacement_enabled: setting.replacement_limit > 0,
            preview: false,
        }
    }

    pub async fn get_state(&self) -> Result<DiscoveryStateDto, String> {
        let status = self.get_status().await?;
        let songs = self
            .cache
            .current_batch
            .lock()
            .await
            .clone()
            .unwrap_or_default();
        Ok(status.with_songs(songs))
    }

    /// A draft preview samples independently and never enters the real discovery lifecycle.
    pub async fn prepare_preview(
        &self,
        setting: &MusicSetting,
    ) -> Result<DiscoveryStateDto, String> {
        let mut setting = setting.clone();
        setting.normalize_preferences();
        let (songs, remaining) = self.prepare(&setting).await?;
        Ok(DiscoveryStateDto {
            songs,
            batch_epoch: 0,
            remaining_songs: remaining,
            replacements_remaining: setting.replacement_limit,
            exclusion_enabled: setting.recent_exclusion_mode != HistoryExclusion::Off
                && setting.recent_exclusion_limit > 0
                || setting.hand.enabled,
            replacement_enabled: setting.replacement_limit > 0,
            preview: true,
        })
    }

    pub async fn replacement_ticket_in_operation(
        &self,
        args: &PlaySongArgs,
        epoch: u64,
        _guard: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<ReplacementTicket, String> {
        if self.cache.current_batch_epoch() != epoch {
            return Err("歌曲来源已改变，请重新发现歌曲".into());
        }
        let setting = self.settings()?;
        let session = self.cache.discovery_session.lock().await.clone();
        if setting.replacement_limit == 0 || session.replacement_used >= setting.replacement_limit {
            return Err("本次发现的替换次数已用完".into());
        }
        let current = self
            .cache
            .current_batch
            .lock()
            .await
            .clone()
            .ok_or("歌曲来源已改变，请重新发现歌曲")?;
        let index = current
            .iter()
            .position(|song| matches_identity(song, args))
            .ok_or("歌曲来源已改变，请重新发现歌曲")?;
        if current[index].mystery_mode {
            return Err("神秘歌曲不能替换".into());
        }
        let SamplingInputs {
            snapshot,
            mut excluded,
            weights,
            ..
        } = self.sampling_inputs(&setting)?;
        if !setting.enabled_sources().any(|source| source.platform == args.platform
            && source.source_id == args.source_id && source.source_kind == args.source_kind) {
            return Err("歌曲来源已改变，请重新发现歌曲".into());
        }
        excluded.extend(current.iter().map(|song| song.song_id.clone()));
        excluded.extend(session.replaced_song_ids);
        if self.cache.detail_on_cooldown(&args.platform)
            && crate::platforms::detail_loader_for(&args.platform)
                .is_ok_and(|loader| loader.persistent_details())
        {
            exclude_uncached(snapshot.playlist(), &self.cache, &mut excluded).await;
        }
        let mut candidate =
            select_batch_weighted(snapshot.playlist(), 1, false, 0, &excluded, &weights)
                .map_err(|_| "没有可替换的歌曲".to_string())?
                .songs
                .remove(0);
        let source_index = snapshot.assign_source(&mut candidate);
        Ok(ReplacementTicket {
            epoch,
            generation: self.cache.generation(),
            cancel_version: self.cache.discovery_cancel_version(),
            index,
            original: args.clone(),
            setting,
            source_data: snapshot.sources[source_index].clone(),
            candidate,
        })
    }

    pub async fn prepare_replacement(
        &self,
        ticket: ReplacementTicket,
    ) -> Result<PreparedReplacement, String> {
        self.prepare_replacement_with_diagnostics(ticket)
            .await
            .map_err(|error| error.message)
    }

    pub async fn prepare_replacement_with_diagnostics(
        &self,
        ticket: ReplacementTicket,
    ) -> Result<PreparedReplacement, ReplacementFailure> {
        let failure = |code: String, message: String| ReplacementFailure {
            platform: ticket.candidate.platform.clone(),
            candidate_id: ticket.candidate.song_id.clone(),
            code,
            message,
        };
        let preparing = Box::pin(async {
            let deadline = Instant::now() + BATCH_PREPARATION_TIMEOUT;
            let mut song = tokio::time::timeout_at(
                deadline,
                load_snapshot_card(
                    &ticket.source_data,
                    &ticket.setting,
                    &self.cache,
                    ticket.candidate.clone(),
                ),
            )
            .await
            .map_err(|_| failure("detail_timeout".into(), "网络连接超时".into()))?
            .map_err(|error| {
                failure(
                    format!("detail_{}", error.diagnostic_code()),
                    "歌曲信息不可用，请重试".into(),
                )
            })?;
            song.cover_data_uri = tokio::time::timeout_at(
                deadline,
                prepare_song_cover(&self.cache, &song.album_pic_url),
            )
            .await
            .map_err(|_| failure("cover_timeout".into(), "网络连接超时".into()))?
            .map_err(|error| {
                let code = if error == "封面不是支持的图片格式" {
                    "cover_invalid_format"
                } else {
                    "cover_load_failed"
                };
                failure(code.into(), error)
            })?;
            Ok(song)
        });
        let result = tokio::select! {
            biased;
            _ = self.cache.discovery_cancelled(ticket.cancel_version) => {
                return Err(failure("cancelled".into(), DISCOVERY_CANCELLED.into()));
            }
            result = preparing => result,
        };
        self.cache.trace_queue(
            if result.is_ok() {
                "replacement_ready"
            } else {
                "replacement_failed"
            },
            self.cache.batch_count().await,
        );
        Ok(PreparedReplacement {
            ticket,
            song: result?,
        })
    }

    pub async fn commit_replacement_in_operation(
        &self,
        prepared: PreparedReplacement,
        _guard: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<DiscoveryStateDto, String> {
        let ticket = prepared.ticket;
        if self.cache.current_batch_epoch() != ticket.epoch
            || self.cache.generation() != ticket.generation
            || self.cache.discovery_cancel_version() != ticket.cancel_version
            || !self
                .settings()?
                .has_same_discovery_configuration(&ticket.setting)
        {
            return Err("歌曲来源已改变，请重新发现歌曲".into());
        }
        let current = self
            .cache
            .current_batch
            .lock()
            .await
            .clone()
            .ok_or("歌曲来源已改变，请重新发现歌曲")?;
        if !current
            .get(ticket.index)
            .is_some_and(|song| matches_identity(song, &ticket.original))
            || current
                .iter()
                .any(|song| song.song_id == prepared.song.song_id)
        {
            return Err("歌曲来源已改变，请重新发现歌曲".into());
        }
        let session = self.cache.discovery_session.lock().await.clone();
        if session.replacement_used >= ticket.setting.replacement_limit
            || session.replaced_song_ids.contains(&prepared.song.song_id)
        {
            return Err("本次发现的替换次数已用完".into());
        }
        if !self
            .cache
            .replace_current_card(ticket.index, prepared.song.clone())
            .await
        {
            return Err("歌曲来源已改变，请重新发现歌曲".into());
        }
        // A new visible card must not coexist in a deduplicated future batch.
        if ticket.setting.deduplicate_preloaded_batches {
            self.cache
                .filter_preloads(
                    &HashSet::from([(
                        prepared.song.platform.clone(),
                        prepared.song.song_id.clone(),
                    )]),
                    "replacement",
                )
                .await;
        }
        self.get_state().await
    }

    /// Preserve or release songs according to the existing cancel preference.
    pub async fn cancel(&self) -> Result<(), String> {
        self.cache.signal_discovery_cancel();
        let guard = self.cache.operation.lock().await;
        self.cancel_in_operation(&guard).await
    }

    /// Like `cancel`, while the host retains the operation lock through its notifications.
    pub async fn cancel_in_operation(
        &self,
        _guard: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<(), String> {
        if self.settings()?.refresh_on_cancel {
            self.cache.release_current_batch().await;
            self.cache.trace_queue("cancel", self.cache.batch_count().await);
        } else {
            self.cache.requeue_current_batch().await;
            self.cache.trace_queue("requeue", self.cache.batch_count().await);
        }
        Ok(())
    }

    /// Validate the requested identity against the current batch before opening a client.
    /// The caller holds `Cache::operation` across this check, client invocation and completion.
    pub async fn playback_target(&self, args: &PlaySongArgs) -> Result<String, String> {
        let current = self.cache.current_batch.lock().await;
        let song = current
            .as_ref()
            .and_then(|batch| {
                batch.iter().find(|song| {
                    song.song_id == args.song_id
                        && song.platform == args.platform
                        && song.source_id == args.source_id
                        && song.source_kind == args.source_kind
                })
            })
            .ok_or("歌曲来源已改变，请重新发现歌曲")?;
        let actual = PlaySongArgs {
            filename: song.filename.clone(),
            ..args.clone()
        };
        crate::platforms::build_scheme_url(&actual).map_err(|error| error.to_string())
    }

    /// Call after the host accepts a validated selection; this does not assert client playback.
    /// The host retains Cache::operation across validation, client opening and this write.
    pub async fn record_selection(&self, args: &PlaySongArgs) -> Result<(), String> {
        let batch = self
            .cache
            .current_batch
            .lock()
            .await
            .as_ref()
            .map(|batch| history_cards(batch))
            .ok_or("歌曲来源已改变，请重新发现歌曲")?;
        let song = batch
            .iter()
            .find(|song| matches_identity(song, args))
            .ok_or("歌曲来源已改变，请重新发现歌曲")?;
        let setting = self.settings()?;
        let newly_displayed = !self.cache.batch_was_displayed(&batch).await;
        // A click proves display even before the acknowledgment acquires the host lock.
        let snapshot = self
            .record_visible_cards(
                if newly_displayed { &batch } else { &[] },
                &setting,
                Some(song),
            )
            .await?;
        if newly_displayed {
            self.cache.mark_batch_displayed(&batch).await;
        }
        if setting.recent_exclusion_mode == HistoryExclusion::Selected {
            self.exclude_history_preloads(&setting, &song.platform, snapshot.as_ref())
                .await?;
        } else if newly_displayed && setting.recent_exclusion_mode == HistoryExclusion::Discovered {
            self.exclude_history_preloads(&setting, &song.platform, snapshot.as_ref())
                .await?;
        }
        Ok(())
    }

    /// Acknowledge after the entire batch is decoded and visible, never during preload.
    /// A delayed acknowledgment for a cancelled/replaced batch is ignored.
    pub async fn record_discovery_displayed(
        &self,
        identities: &[PlaySongArgs],
    ) -> Result<bool, String> {
        let current = self
            .cache
            .current_batch
            .lock()
            .await
            .as_ref()
            .map(|batch| history_cards(batch));
        let Some(batch) = current.filter(|batch| {
            !batch.is_empty()
                && batch.len() == identities.len()
                && batch
                    .iter()
                    .zip(identities)
                    .all(|(song, args)| matches_identity(song, args))
        }) else {
            return Ok(false);
        };
        if self.cache.batch_was_displayed(&batch).await {
            return Ok(true);
        }
        let setting = self.settings()?;
        let snapshot = self.record_visible_cards(&batch, &setting, None).await?;
        if self.cache.mark_batch_displayed(&batch).await
            && setting.recent_exclusion_mode == HistoryExclusion::Discovered
        {
            self.exclude_history_preloads(&setting, &batch[0].platform, snapshot.as_ref())
                .await?;
        }
        Ok(true)
    }

    /// A host that presented the current batch natively acknowledges the same
    /// cards without a webview round trip. A stale current batch or a repeated
    /// presentation is ignored, so this can run on every window show.
    pub async fn record_presented_batch(&self) -> Result<bool, String> {
        let batch = self.cache.current_batch.lock().await.clone().unwrap_or_default();
        if batch.is_empty() || self.cache.batch_was_displayed(&batch).await {
            return Ok(false);
        }
        self.record_discovery_displayed(&play_args(&batch)).await
    }

    async fn record_visible_cards(
        &self,
        batch: &[SongCardDto],
        setting: &MusicSetting,
        selected: Option<&SongCardDto>,
    ) -> Result<Option<HistorySnapshot>, String> {
        let session = self.cache.discovery_session.lock().await.clone();
        let fresh: Vec<_> = batch
            .iter()
            .filter(|song| !session.displayed_song_ids.contains(&song.song_id))
            .cloned()
            .collect();
        if fresh.is_empty() && selected.is_none() {
            return Ok(None);
        }
        self.save_history_covers(&fresh).await?;
        let snapshot = self
            .history
            .record_events(&fresh, !session.round_displayed, selected)
            .map_err(|e| e.to_string())?;
        let mut current_session = self.cache.discovery_session.lock().await;
        current_session.round_displayed |= !fresh.is_empty();
        current_session
            .displayed_song_ids
            .extend(fresh.into_iter().map(|song| song.song_id));
        drop(current_session);
        if setting.weighting_mode() != DiscoveryWeightingMode::None {
            self.cache.weights_changed();
        }
        Ok(Some(snapshot))
    }

    async fn save_history_covers(&self, songs: &[SongCardDto]) -> Result<(), String> {
        let mut covers = Vec::new();
        for song in songs {
            let url = song
                .real_cover_url
                .as_deref()
                .unwrap_or(&song.album_pic_url);
            if let Some(bytes) = self.cache.get_image(url).await {
                covers.push((library_key(&song.platform, "song", &song.song_id), bytes));
            }
        }
        save_library_covers(&self.store.root().join("history/covers"), &covers)?;
        Ok(())
    }

    async fn exclude_history_preloads(
        &self,
        setting: &MusicSetting,
        platform: &str,
        snapshot: Option<&HistorySnapshot>,
    ) -> Result<(), String> {
        if setting.recent_exclusion_mode == HistoryExclusion::Off || setting.recent_exclusion_limit == 0 {
            return Ok(());
        }
        let ranked = setting.weighting_mode() == DiscoveryWeightingMode::Ranked;
        let (mode, limit) = if ranked {
            ranked_scope(setting)
        } else {
            (setting.recent_exclusion_mode, setting.recent_exclusion_limit)
        };
        let excluded = match snapshot {
            Some(snapshot) => snapshot.exclusion_ids(platform, mode, limit, ranked),
            None => {
                let history = self.history.load().map_err(|error| error.to_string())?;
                history.exclusion_ids(platform, mode, limit, ranked)
            }
        }
        .into_iter()
        .map(|song| (platform.to_string(), song))
        .collect();
        self.cache.exclude_preloads(&excluded).await;
        Ok(())
    }

    pub fn history(&self) -> Result<Vec<HistoryEntry>, String> {
        self.history_snapshot(None).map(|snapshot| snapshot.entries.unwrap())
    }

    pub fn history_snapshot(&self, revision: Option<u64>) -> Result<crate::history::HistoryRead, String> {
        self.cache
            .history_snapshot(&self.history, revision)
            .map_err(|error| error.to_string())
    }

    /// Fill legacy mystery placeholders without holding the discovery operation lock on I/O.
    /// Up to 100 unique songs, four requests at a time and 20 seconds total; unavailable
    /// sources stay intact and can be repaired on a later visit. Cover URLs and bytes are untouched.
    pub async fn repair_history_metadata(&self, limit: usize) -> Result<usize, String> {
        let snapshot = self.history.load().map_err(|error| error.to_string())?;
        let mut candidate_indices: HashMap<(String, String, String, String), usize> =
            HashMap::new();
        let mut candidates: Vec<Vec<HistoryEntry>> = Vec::new();
        let mut rows: Vec<_> = snapshot
            .discovered
            .into_iter()
            .chain(snapshot.selected)
            .filter(HistoryEntry::has_hidden_metadata)
            .collect();
        rows.sort_by_key(|row| {
            std::cmp::Reverse(
                row.discovered_at
                    .unwrap_or(0)
                    .max(row.selected_at.unwrap_or(0)),
            )
        });
        for row in rows {
            let key = (
                row.platform.clone(),
                row.song_id.clone(),
                row.source_id.clone(),
                row.source_kind.clone(),
            );
            if let Some(index) = candidate_indices.get(&key) {
                candidates[*index].push(row);
            } else if candidates.len() < limit.min(100) {
                candidate_indices.insert(key, candidates.len());
                candidates.push(vec![row]);
            }
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let mut candidates = candidates.into_iter();
        let mut repairs = Vec::new();
        loop {
            let group = [
                candidates.next(),
                candidates.next(),
                candidates.next(),
                candidates.next(),
            ];
            if group.iter().all(Option::is_none) {
                break;
            }
            let [a, b, c, d] = group;
            let result = tokio::time::timeout_at(deadline, async {
                tokio::join!(
                    self.repair_history_group(a),
                    self.repair_history_group(b),
                    self.repair_history_group(c),
                    self.repair_history_group(d)
                )
            })
            .await;
            let Ok((a, b, c, d)) = result else {
                break;
            };
            for (originals, metadata) in [a, b, c, d].into_iter().flatten() {
                repairs.extend(originals.into_iter().map(|row| (row, metadata.clone())));
            }
        }
        let _guard = self.cache.operation.lock().await;
        self.history
            .repair_metadata(&repairs)
            .map_err(|error| error.to_string())
    }

    async fn repair_history_group(
        &self,
        originals: Option<Vec<HistoryEntry>>,
    ) -> Option<(Vec<HistoryEntry>, CanonicalSongMetadata)> {
        let originals = originals?;
        let entry = originals.first()?;
        let kind = SourceKind::parse(&entry.source_kind).ok()?;
        let raw = self
            .store
            .load_json(&entry.platform, &entry.source_id, kind)
            .ok()?;
        let loader = crate::platforms::detail_loader_for(&entry.platform).ok()?;
        let metadata = tokio::time::timeout(Duration::from_secs(8), async {
            let _slot = self.cache.detail_slot().await;
            loader.load_song_metadata(&raw, &entry.song_id).await
        })
        .await
        .ok()?
        .ok()?;
        Some((originals, metadata))
    }

    /// The host holds Cache::operation and can request preload again after clearing.
    pub async fn clear_history(&self) -> Result<(), String> {
        self.history.clear().map_err(|error| error.to_string())?;
        self.cache.reset_preloads("history_clear").await;
        Ok(())
    }

    /// Hosts retain the operation lock while applying a complete batch edit and notifying.
    pub async fn mutate_history(&self, mutation: &HistoryMutationDto) -> Result<(), String> {
        self.history.mutate(mutation).map_err(|e| e.to_string())?;
        self.cache.reset_preloads("history_edit").await;
        Ok(())
    }

    /// At most one visible page. Input identifies existing records, never paths or URLs.
    /// No operation lock is held during requests; the final merge rechecks original rows.
    pub async fn history_covers(
        &self,
        identities: &[HistoryIdentity],
    ) -> Result<Vec<HistoryCoverDto>, String> {
        self.history_artwork(identities, None).await
    }

    pub async fn history_thumbnails(
        &self,
        identities: &[HistoryIdentity],
        encode: HistoryThumbnailEncoder,
    ) -> Result<Vec<HistoryCoverDto>, String> {
        self.history_artwork(identities, Some(encode)).await
    }

    async fn history_artwork(
        &self,
        identities: &[HistoryIdentity],
        encode: Option<HistoryThumbnailEncoder>,
    ) -> Result<Vec<HistoryCoverDto>, String> {
        let wanted: HashSet<_> = identities
            .iter()
            .map(|id| (id.platform.clone(), id.song_id.clone()))
            .collect();
        if identities.len() > 64 || wanted.len() != identities.len() {
            return Err("发现记录请求无效".into());
        }
        if identities.is_empty() { return Ok(Vec::new()); }
        let (version, rows) = self.cache.history_rows(&self.history, &wanted).map_err(|e| e.to_string())?;
        if wanted.iter().any(|id| !rows.contains_key(id)) {
            return Err("发现记录已改变，请刷新后重试".into());
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let image_epoch = self.cache.image_epoch();
        let root = self.store.root().join("history/covers");
        let mut requested = identities.iter();
        let mut prepared = Vec::new();
        let mut prepared_bytes = 0usize;
        let mut prepared_characters = 0usize;
        loop {
            let group = [
                requested.next(),
                requested.next(),
                requested.next(),
                requested.next(),
            ];
            if group.iter().all(Option::is_none) {
                break;
            }
            let [a, b, c, d] = group;
            let result = tokio::time::timeout_at(deadline, async {
                tokio::join!(
                    self.prepare_history_cover(a, &rows, &root, encode, image_epoch),
                    self.prepare_history_cover(b, &rows, &root, encode, image_epoch),
                    self.prepare_history_cover(c, &rows, &root, encode, image_epoch),
                    self.prepare_history_cover(d, &rows, &root, encode, image_epoch)
                )
            })
            .await;
            let Ok((a, b, c, d)) = result else {
                break;
            };
            for mut cover in [a, b, c, d].into_iter().flatten() {
                cover.bytes = cover.bytes.filter(|bytes| {
                    prepared_bytes = prepared_bytes.saturating_add(bytes.len());
                    prepared_bytes <= 8 * 1024 * 1024
                });
                cover.data = cover.data.filter(|data| {
                    prepared_characters = prepared_characters.saturating_add(data.len());
                    prepared_characters <= 8 * 1024 * 1024
                });
                prepared.push(cover);
            }
        }
        let mut covers = Vec::new();
        if encode.is_none() {
            for cover in &prepared {
                if let Some(bytes) = cover.bytes.clone() {
                    covers.push((library_key(&cover.row.platform, "song", &cover.row.song_id), bytes));
                }
            }
            // Legacy callers can read the original archive as soon as their request returns.
            save_library_covers(&root, &covers)?;
            covers.clear();
        }
        let _guard = self.cache.operation.lock().await;
        let current_rows =
            if self.history.version().map_err(|e| e.to_string())? == version {
                rows
            } else {
                self.cache.history_rows(&self.history, &wanted).map_err(|e| e.to_string())?.1
            };
        let mut repairs = Vec::new();
        let mut prepared_data = HashMap::new();
        let mut thumbnails = HashMap::new();
        for PreparedHistoryCover {
            row,
            detail,
            bytes,
            data,
            thumbnail,
        } in prepared
        {
            let key = (row.platform.clone(), row.song_id.clone());
            if current_rows.get(&key) != Some(&row) {
                continue;
            }
            if encode.is_none() || image_epoch == self.cache.image_epoch() {
                prepared_data.insert(key, data);
                if let Some((key, bytes)) = thumbnail {
                    thumbnails.insert(key, bytes);
                }
                if encode.is_some() {
                    if let Some(bytes) = bytes {
                        covers.push((library_key(&row.platform, "song", &row.song_id), bytes));
                    }
                }
            }
            if let Some(detail) = detail {
                repairs.push((row, detail));
            }
        }
        if !repairs.is_empty() {
            let mut current = self.history.load().map_err(|e| e.to_string())?;
            self.history
                .repair_cover_metadata(&mut current, &repairs)
                .map_err(|e| e.to_string())?;
        }
        if encode.is_none() {
            for id in identities {
                let key = (id.platform.clone(), id.song_id.clone());
                if !prepared_data.contains_key(&key) && current_rows.contains_key(&key) {
                    let data = read_library_cover_cached(&self.cache, &root, &library_key(&id.platform, "song", &id.song_id)).await;
                    prepared_data.insert(key, data);
                }
            }
        } else if !covers.is_empty() || !thumbnails.is_empty() {
            // Cold artwork can reach the page before its atomic disk writes complete.
            // Recheck both stamps so a late writer cannot repopulate cleared or replaced data.
            let history = HistoryStore::new(self.store.root());
            let version = history.version().map_err(|e| e.to_string())?;
            let cache = self.cache.clone();
            let thumbnail_root = root.clone();
            tokio::spawn(async move {
                let _guard = cache.operation.lock().await;
                if image_epoch != cache.image_epoch() {
                    return;
                }
                let rows_match = history.version().ok() == Some(version)
                    || cache.history_rows(&history, &wanted).is_ok_and(|(_, rows)| rows == current_rows);
                if rows_match {
                    let result = tokio::task::spawn_blocking(move || {
                        save_library_covers(&thumbnail_root, &covers)?;
                        save_history_thumbnails(&thumbnail_root, thumbnails)
                    }).await;
                    if !matches!(result, Ok(Ok(()))) {
                        eprintln!("历史缩略图缓存写入失败");
                    }
                }
            });
        }
        let mut bytes = 0usize;
        Ok(identities
            .iter()
            .map(|id| {
                let key = (id.platform.clone(), id.song_id.clone());
                let data = match prepared_data.remove(&key) {
                    Some(data) => data,
                    None => None,
                };
                let data = data.filter(|data| {
                    bytes = bytes.saturating_add(data.len());
                    bytes <= 8 * 1024 * 1024
                });
                HistoryCoverDto {
                    platform: id.platform.clone(),
                    song_id: id.song_id.clone(),
                    cover_data_uri: data,
                }
            })
            .collect())
    }

    async fn prepare_history_cover(
        &self,
        identity: Option<&HistoryIdentity>,
        rows: &HashMap<(String, String), HistoryEntry>,
        root: &Path,
        encode: Option<HistoryThumbnailEncoder>,
        epoch: u64,
    ) -> Option<PreparedHistoryCover> {
        let identity = identity?;
        let row = rows
            .get(&(identity.platform.clone(), identity.song_id.clone()))?
            .clone();
        let key = library_key(&row.platform, "song", &row.song_id);
        if let Some(encode) = encode {
            if let Some(bytes) = stored_history_source(root, &key).await {
                let (data, thumbnail) = history_thumbnail(&self.cache, root, bytes, encode, epoch).await;
                return Some(PreparedHistoryCover { row, detail: None, bytes: None, data, thumbnail });
            }
        } else if let Some(data) = read_library_cover_cached(&self.cache, root, &key).await {
            return Some(PreparedHistoryCover {
                row,
                detail: None,
                bytes: None,
                data: Some(data),
                thumbnail: None,
            });
        }
        tokio::time::timeout(Duration::from_secs(8), async {
            let detail = if row.cover_url.is_empty() || row.has_hidden_metadata() {
                let raw = self
                    .store
                    .load_json(
                        &row.platform,
                        &row.source_id,
                        SourceKind::parse(&row.source_kind).ok()?,
                    )
                    .ok()?;
                let loader = crate::platforms::detail_loader_for(&row.platform).ok()?;
                let _slot = self.cache.detail_slot().await;
                Some(
                    loader
                        .load_song_detail(&raw, &row.song_id, false, "")
                        .await
                        .ok()?,
                )
            } else {
                None
            };
            let url = detail.as_ref().map_or(row.cover_url.as_str(), |detail| {
                detail.album_pic_url.as_str()
            });
            if let Some(encode) = encode {
                let bytes = history_source_cover(&self.cache, url, epoch).await;
                let (data, thumbnail) = match &bytes {
                    Some(bytes) => history_thumbnail(&self.cache, root, bytes.clone(), encode, epoch).await,
                    None => (None, None),
                };
                Some(PreparedHistoryCover { row, detail, bytes, data, thumbnail })
            } else {
                let data = prepare_song_cover(&self.cache, url).await.ok().flatten();
                let bytes = self.cache.get_image(url).await;
                Some(PreparedHistoryCover { row, detail, bytes, data, thumbnail: None })
            }
        })
        .await
        .ok()
        .flatten()
    }
}

fn matches_identity(song: &SongCardDto, args: &PlaySongArgs) -> bool {
    song.song_id == args.song_id
        && song.platform == args.platform
        && song.source_id == args.source_id
        && song.source_kind == args.source_kind
}

/// Keep real metadata and cover identity, never the large prepared Base64 bytes.
fn history_cards(batch: &[SongCardDto]) -> Vec<SongCardDto> {
    batch
        .iter()
        .filter(|song| song.details_ready())
        .map(|song| SongCardDto {
            song_id: song.song_id.clone(),
            title: song.title.clone(),
            artist_names: song.artist_names.clone(),
            platform: song.platform.clone(),
            source_id: song.source_id.clone(),
            source_kind: song.source_kind.clone(),
            mystery_mode: song.mystery_mode,
            real_metadata: song.real_metadata.clone(),
            real_cover_url: song.real_cover_url.clone(),
            album_pic_url: song.album_pic_url.clone(),
            ..Default::default()
        })
        .collect()
}

/// Playback identities of a presented batch for the display acknowledgment.
fn play_args(batch: &[SongCardDto]) -> Vec<PlaySongArgs> {
    batch
        .iter()
        .map(|song| PlaySongArgs {
            platform: song.platform.clone(),
            song_id: song.song_id.clone(),
            source_id: song.source_id.clone(),
            source_kind: song.source_kind.clone(),
            filename: song.filename.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    mod web_details;

    use super::*;
    use crate::settings::music_setting::{SourceConfig, MAX_HISTORY_LIMIT};
    use serde_json::json;
    use std::path::PathBuf;

    #[tokio::test]
    async fn stoke_draws_only_unheld_songs_and_records_each_choice() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source_many(4);
        fixture.configure(|s| {
            s.hand.enabled = true;
            s.hand.stoke = true;
            s.hand.capacity = 2;
        });
        let service = fixture.service(Cache::new());
        let settings = service.settings().unwrap();
        let store = HandStore::new(&fixture.0);
        let ids = ["0", "1"].map(|id| store.add(SongCardDto {
            song_id: id.into(), platform: "Spotify".into(), ..Default::default()
        }, &settings.hand).unwrap().id);
        let songs = service.prepare_stoke(&settings, 2).await.unwrap();
        assert_eq!(songs.iter().filter(|s| s.mystery_mode).count(), 1);
        assert!(songs.iter().all(|s| matches!(s.song_id.as_str(), "2" | "3")));
        service.commit_stoke(&settings, &ids, songs).await.unwrap();
        let held = store.load().unwrap().cards;
        assert_eq!(held.len(), 2);
        assert!(held.iter().all(|c| !ids.contains(&c.id)));
        let history = service.history.load().unwrap();
        assert_eq!(history.selected.len(), 2);
        assert_eq!(history.discovered.len(), 2);
        assert!(service.cache.current_batch.lock().await.is_none());
    }

    #[tokio::test]
    async fn one_batch_uses_one_history_snapshot_and_the_next_batch_reads_new_events() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        fixture.configure(|setting| {
            setting.mystery_songs_enabled = false;
            setting.recent_exclusion_mode = HistoryExclusion::Selected;
            setting.recent_exclusion_limit = 1;
            setting.discovery_weighting.enabled = true;
        });
        let service = fixture.service(Cache::new());
        service
            .history
            .record_selected(
                &SongCardDto {
                    platform: "Spotify".into(),
                    song_id: "a".into(),
                    title: "A".into(),
                    ..Default::default()
                },
                MAX_HISTORY_LIMIT,
            )
            .unwrap();
        let setting = service.settings().unwrap();
        let captured = service.sampling_inputs(&setting).unwrap();
        assert!(captured.excluded.contains("a"));
        assert!(captured.weights["a"] < captured.weights["b"]);
        service.history.clear().unwrap();
        let batch = service
            .prepare_inputs(&setting, BATCH_PREPARATION_TIMEOUT, captured)
            .await
            .unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].song_id, "b");
        let fresh = service.sampling_inputs(&setting).unwrap();
        assert!(fresh.excluded.is_empty());
        assert_eq!(fresh.weights["a"], fresh.weights["b"]);
    }

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "discoas-service-{}-{}",
                std::process::id(),
                rand::random::<u64>()
            ));
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }
        fn service(&self, cache: Arc<Cache>) -> DiscoveryService {
            DiscoveryService::new(&self.0, cache)
        }
        fn settings(&self, refresh: bool) {
            let setting = MusicSetting {
                normal_song_count: 1,
                mystery_songs_enabled: true,
                mystery_song_count: 1,
                preload_batch_count: 2,
                refresh_on_cancel: refresh,
                sources: vec![SourceConfig {
                    platform: "Spotify".into(),
                    source_id: "source".into(),
                    source_kind: "playlist".into(),
                    title: "fixture".into(),
                    remark: String::new(),
                    updated_at: String::new(),
                    enabled: true,
                }],
                ..Default::default()
            };
            setting
                .save_to_path(&self.0.join("settings/music_setting.json"))
                .unwrap();
        }
        fn source(&self) {
            let cover = self.0.join("cover.png");
            std::fs::write(&cover, b"\x89PNG\r\n\x1a\nfixture").unwrap();
            LibraryStore::new(self.0.clone())
                .save_playlist_json(
                    "Spotify",
                    "source",
                    SourceKind::Playlist,
                    &json!({
                        "playlist_album_name":"fixture", "song_ids":["a","b","a"],
                        "tracks_info":[
                            {"id":"a","name":"A","artists":["Artist"],"coverUrl":cover},
                            {"id":"b","name":"B","artists":["Artist"],"coverUrl":cover}
                        ]
                    }),
                )
                .unwrap();
        }

        fn source_many(&self, count: usize) {
            let cover = self.0.join("cover.png");
            std::fs::write(&cover, b"\x89PNG\r\n\x1a\nfixture").unwrap();
            let ids: Vec<_> = (0..count).map(|id| id.to_string()).collect();
            LibraryStore::new(self.0.clone()).save_playlist_json("Spotify","source",SourceKind::Playlist,&json!({"song_ids":ids,"tracks_info":ids.iter().map(|id|json!({"id":id,"name":format!("Song {id}"),"artists":["Artist"],"coverUrl":cover})).collect::<Vec<_>>()})).unwrap();
        }
        fn configure(&self, mutate: impl FnOnce(&mut MusicSetting)) {
            let path = self.0.join("settings/music_setting.json");
            let mut setting = MusicSetting::load_from_path(&path).unwrap();
            mutate(&mut setting);
            setting.save_to_path(&path).unwrap();
        }

        fn exclusion(&self, mode: HistoryExclusion, limit: u32) {
            let path = self.0.join("settings/music_setting.json");
            let mut setting = MusicSetting::load_from_path(&path).unwrap();
            setting.recent_exclusion_mode = mode;
            setting.recent_exclusion_limit = limit;
            setting.save_to_path(&path).unwrap();
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn hand_discovery_has_independent_batches_and_budgets_with_shared_persistent_operations()
    {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source_many(9);
        fixture.configure(|s| {
            s.hand_discovery.enabled = true;
            s.replacement_limit = 2;
        });
        let main_cache = Cache::new();
        let hand_cache = Cache::independent(&main_cache);
        let main = fixture.service(main_cache.clone());
        let hand = DiscoveryService::for_hand(&fixture.0, hand_cache.clone());
        let original = main.discover(false).await.unwrap();
        let guard = main_cache.operation.lock().await;
        assert!(hand_cache.operation.try_lock().is_err());
        drop(guard);
        hand.discover(false).await.unwrap();
        replace(&hand, &hand_cache, 0).await;
        assert_eq!(hand.get_state().await.unwrap().replacements_remaining, 1);
        let unchanged = main.discover(false).await.unwrap();
        assert_eq!(unchanged.songs, original.songs);
        assert_eq!(unchanged.state.batch_epoch, original.state.batch_epoch);
        assert_eq!(unchanged.state.replacements_remaining, 2);
        hand.discover(true).await.unwrap();
        assert_eq!(hand.get_state().await.unwrap().replacements_remaining, 2);
        assert_eq!(main_cache.current_batch_epoch(), original.state.batch_epoch);
    }

    #[tokio::test]
    async fn hand_discovery_collection_preserves_other_candidates_and_full_hand_does_not_consume_them(
    ) {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source_many(7);
        fixture.configure(|s| {
            s.hand.enabled = true;
            s.hand.capacity = 1;
            s.hand_discovery.enabled = true;
        });
        let cache = Cache::new();
        let hand = DiscoveryService::for_hand(&fixture.0, cache.clone());
        let batch = hand.discover(false).await.unwrap();
        let guard = cache.operation.lock().await;
        let selected = hand
            .collect_hand_card(&identities(&batch.songs)[0], batch.state.batch_epoch)
            .await
            .unwrap();
        let remaining = hand.get_state().await.unwrap();
        assert_eq!(remaining.songs.len(), batch.songs.len() - 1);
        assert!(hand
            .collect_hand_card(&identities(&remaining.songs)[0], remaining.batch_epoch)
            .await
            .is_err());
        assert_eq!(hand.get_state().await.unwrap().songs, remaining.songs);
        assert_eq!(
            HandStore::new(&fixture.0).load().unwrap().cards[0].id,
            selected.id
        );
        drop(guard);
        let next = hand.discover(true).await.unwrap();
        assert!(next
            .songs
            .iter()
            .all(|c| c.song_id != selected.song.song_id));
        fixture.configure(|s| s.hand_discovery.enabled = false);
        assert!(hand.discover(false).await.is_err());
    }

    #[tokio::test]
    async fn collecting_removes_held_cards_from_visible_and_preloaded_batches_without_a_new_round()
    {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source_many(7);
        fixture.configure(|s| {
            s.hand.enabled = true;
            s.hand.keep_discovery_open = true;
            s.hand.capacity = 2;
            s.discovery_weighting.enabled = true;
        });
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let batch = service.discover(false).await.unwrap();
        let args = identities(&batch.songs);
        let guard = cache.operation.lock().await;
        let first = service
            .collect_hand_card(&args[0], batch.state.batch_epoch)
            .await
            .unwrap();
        let state = service.get_state().await.unwrap();
        assert_eq!(state.songs.len(), 1);
        assert_eq!(state.remaining_songs, 6);
        assert!(!state.songs.iter().any(|s| s.song_id == first.song.song_id));
        assert!(service
            .collect_hand_card(&args[1], batch.state.batch_epoch)
            .await
            .is_err());
        service
            .collect_hand_card(&args[1], state.batch_epoch)
            .await
            .unwrap();
        assert!(service.get_state().await.unwrap().songs.is_empty());
        drop(guard);
        service.preload().await.unwrap();
        let held = HandStore::new(&fixture.0).held_ids("Spotify").unwrap();
        assert!(cache
            .song_batches
            .lock()
            .await
            .iter()
            .flatten()
            .all(|s| !held.contains(&s.song_id)));
        let history = HistoryStore::new(&fixture.0).load().unwrap();
        assert_eq!(history.selected.len(), 2);
        assert_eq!(
            serde_json::to_value(history.weighting).unwrap()["rounds"]["Spotify"],
            1
        );
        let guard = cache.operation.lock().await;
        HandStore::new(&fixture.0).remove(&first.id).unwrap();
        service.sync_hand_exclusions().await.unwrap();
        assert_eq!(service.get_state().await.unwrap().remaining_songs, 6);
        drop(guard);
    }

    #[tokio::test]
    async fn full_hand_keeps_the_discovery_card_and_default_collection_closes_the_batch() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source_many(4);
        fixture.configure(|s| {
            s.hand.enabled = true;
            s.hand.capacity = 1;
        });
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let batch = service.discover(false).await.unwrap();
        let args = identities(&batch.songs);
        {
            let _guard = cache.operation.lock().await;
            service
                .collect_hand_card(&args[0], batch.state.batch_epoch)
                .await
                .unwrap();
        }
        assert!(service.get_state().await.unwrap().songs.is_empty());
        let next = service.discover(false).await.unwrap();
        let next_args = identities(&next.songs);
        {
            let _guard = cache.operation.lock().await;
            assert_eq!(
                service
                    .collect_hand_card(&next_args[0], next.state.batch_epoch)
                    .await
                    .unwrap_err(),
                "错误：手牌已满"
            );
        }
        assert_eq!(service.get_state().await.unwrap().songs, next.songs);
        fixture.configure(|s| s.sources.clear());
        cache.invalidate().await;
        let card = HandStore::new(&fixture.0).load().unwrap().cards.remove(0);
        assert!(crate::platforms::build_scheme_url(&card.playback_args())
            .unwrap()
            .contains(&card.song.song_id));
        fixture.configure(|s| s.hand.enabled = false);
        assert_eq!(HandStore::new(&fixture.0).load().unwrap().cards.len(), 1);
    }

    #[tokio::test]
    async fn desktop_and_headless_use_the_same_prepared_discovery_and_cancel_flow() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let batch = service.discover(false).await.unwrap();
        assert!(batch.newly_selected);
        assert_eq!(batch.songs.len(), 2);
        assert_ne!(batch.songs[0].song_id, batch.songs[1].song_id);
        assert!(!batch.songs[0].mystery_mode);
        assert!(batch.songs[0].cover_data_uri.is_some());
        assert!(batch.songs[1].mystery_mode);
        assert!(batch.songs[1].album_pic_url.is_empty());
        let reused = service.discover(false).await.unwrap();
        assert!(!reused.newly_selected);
        assert_eq!(reused.songs, batch.songs);
        service.cancel().await.unwrap();
        assert!(cache.current_batch.lock().await.is_none());
        assert_eq!(service.discover(false).await.unwrap().songs, batch.songs);
        fixture.settings(true);
        service.cancel().await.unwrap();
        assert_eq!(cache.batch_count().await, 0);
    }

    #[tokio::test]
    async fn preload_stops_at_configured_capacity_and_cleans_up_after_failure() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        service.preload().await.unwrap();
        assert_eq!(cache.batch_count().await, 2);
        assert!(!cache.is_preloading());
        cache.invalidate().await;
        std::fs::remove_file(fixture.0.join("Spotify/playlist/source.json")).unwrap();
        assert!(service.preload().await.is_err());
        assert!(!cache.is_preloading());
        assert!(cache.current_batch.lock().await.is_none());
    }

    #[tokio::test]
    async fn cancellation_interrupts_foreground_preparation_before_the_operation_lock() {
        let fixture = Fixture::new();
        fixture.settings(true);
        fixture.source();
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let cover = fixture.0.join("cover.png").to_string_lossy().into_owned();
        let lock = cache.image_request_lock(&cover).await;
        let held = lock.lock().await;
        let discovery = tokio::spawn({
            let service = service.clone();
            async move { service.discover(false).await }
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while Arc::strong_count(&lock) < 3 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("preparation reached the blocked cover");
        tokio::time::timeout(Duration::from_secs(2), service.cancel())
            .await
            .expect("cancel must not wait for the blocked cover")
            .unwrap();
        assert!(matches!(discovery.await.unwrap(), Err(error) if error == DISCOVERY_CANCELLED));
        assert!(cache.current_batch.lock().await.is_none());
        assert!(service.history().unwrap().is_empty());
        drop(held);
        assert_eq!(service.discover(false).await.unwrap().songs.len(), 2);
    }

    #[tokio::test]
    async fn weighted_displays_keep_legal_preloads_and_replenish_one_at_a_time() {
        for mode in [
            DiscoveryWeightingMode::Ranked,
            DiscoveryWeightingMode::Traditional,
            DiscoveryWeightingMode::Rotation,
        ] {
            let fixture = Fixture::new();
            fixture.settings(true);
            fixture.source_many(100);
            fixture.configure(|s| {
                s.weighting_mode = mode;
                s.preload_batch_count = 10;
                s.deduplicate_preloaded_batches = true;
            });
            let cache = Cache::new();
            let service = fixture.service(cache.clone());
            service.preload().await.unwrap();
            for _ in 0..12 {
                let batch = service.discover(false).await.unwrap();
                let next = cache.song_batches.lock().await[0][0].song_id.clone();
                assert!(service
                    .record_discovery_displayed(&identities(&batch.songs))
                    .await
                    .unwrap());
                assert_eq!(cache.batch_count().await, 9);
                service.cancel().await.unwrap();
                service.preload().await.unwrap();
                assert_eq!(cache.batch_count().await, 10);
                assert_eq!(cache.song_batches.lock().await[0][0].song_id, next);
            }
        }
    }

    #[tokio::test]
    async fn full_preload_queue_restores_deferred_covers_and_refills_in_order() {
        let fixture = Fixture::new();
        fixture.settings(true);
        fixture.source_many(600);
        fixture.configure(|settings| {
            settings.preload_batch_count = 39;
            settings.normal_song_count = 15;
            settings.mystery_songs_enabled = false;
            settings.deduplicate_preloaded_batches = true;
        });
        let cache = Cache::new();
        let disk =
            crate::image_cache::disk::CoverDiskCache::open(&fixture.0.join("cache"), 128 * 1024)
                .unwrap();
        cache.configure_images(Some(Arc::new(disk)), 0).await;
        let service = fixture.service(cache.clone());

        service.preload().await.unwrap();
        let ids =
            |batch: &[SongCardDto]| batch.iter().map(|s| s.song_id.clone()).collect::<Vec<_>>();
        let queued = {
            let batches = cache.song_batches.lock().await;
            assert_eq!(batches.len(), 39);
            for (index, batch) in batches.iter().enumerate() {
                assert_eq!(batch.len(), 15);
                assert!(batch
                    .iter()
                    .all(|s| s.cover_data_uri.is_some() == (index < 5)));
            }
            batches.iter().map(|batch| ids(batch)).collect::<Vec<_>>()
        };
        assert_eq!(queued.iter().flatten().collect::<HashSet<_>>().len(), 585);
        for (index, expected) in queued.iter().enumerate() {
            let batch = service.discover(true).await.unwrap();
            assert_eq!(&ids(&batch.songs), expected);
            assert!(batch.songs.iter().all(|song| song.cover_data_uri.is_some()));
            if index == 0 {
                assert_eq!(cache.batch_count().await, 38);
                service.preload().await.unwrap();
                assert_eq!(cache.batch_count().await, 39);
            }
        }
        assert_eq!(cache.batch_count().await, 1);
        let last = service.discover(true).await.unwrap();
        assert_eq!(last.songs.len(), 15);
        assert!(last.songs.iter().all(|song| song.cover_data_uri.is_some()));
        assert_eq!(
            queued
                .into_iter()
                .flatten()
                .chain(ids(&last.songs))
                .collect::<HashSet<_>>()
                .len(),
            600
        );
        assert_eq!(cache.batch_count().await, 0);
        assert!(service.history().unwrap().is_empty());
    }

    #[tokio::test]
    async fn preload_without_disk_keeps_deep_covers_and_respects_zero() {
        let fixture = Fixture::new();
        fixture.settings(true);
        fixture.source_many(16);
        fixture.configure(|s| {
            s.mystery_songs_enabled = false;
            s.normal_song_count = 2;
        });
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        for count in [0, 1, 5, 6] {
            fixture.configure(|s| s.preload_batch_count = count);
            service.preload().await.unwrap();
            assert_eq!(cache.batch_count().await, count as usize);
        }
        assert!(cache
            .song_batches
            .lock()
            .await
            .iter()
            .flatten()
            .all(|s| s.cover_data_uri.is_some()));
        std::fs::remove_file(fixture.0.join("cover.png")).unwrap();
        for _ in 0..6 {
            let batch = service.discover(true).await.unwrap();
            assert_eq!(batch.songs.len(), 2);
            assert!(batch.songs.iter().all(|song| song.cover_data_uri.is_some()));
        }
    }

    #[tokio::test]
    async fn failed_details_are_not_preloaded_and_a_later_success_can_fill_the_queue() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let path = fixture.0.join("Spotify/playlist/source.json");
        let mut source: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for track in source["tracks_info"].as_array_mut().unwrap() {
            track["name"] = "".into();
        }
        std::fs::write(&path, serde_json::to_vec(&source).unwrap()).unwrap();
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        assert!(service.preload().await.is_err());
        assert!(!cache.is_preloading());
        assert_eq!(cache.batch_count().await, 0);
        assert!(cache.current_batch.lock().await.is_none());
        assert!(service.history().unwrap().is_empty());

        fixture.source();
        service.preload().await.unwrap();
        assert_eq!(cache.batch_count().await, 2);
        assert!(cache
            .song_batches
            .lock()
            .await
            .iter()
            .flatten()
            .all(|song| song.detail_error.is_none() && song.real_metadata.is_some()));
    }

    #[tokio::test]
    async fn foreground_commits_and_records_only_the_ready_cards() {
        let fixture = Fixture::new();
        fixture.settings(true);
        fixture.source_many(4);
        fixture.configure(|setting| {
            setting.normal_song_count = 4;
            setting.mystery_songs_enabled = false;
        });
        let path = fixture.0.join("Spotify/playlist/source.json");
        let mut source: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for track in &mut source["tracks_info"].as_array_mut().unwrap()[1..] {
            track["name"] = "".into();
        }
        std::fs::write(&path, serde_json::to_vec(&source).unwrap()).unwrap();
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let batch = service.discover(false).await.unwrap();
        assert_eq!(batch.songs.len(), 1);
        assert_eq!(batch.songs[0].song_id, "0");
        assert!(batch.songs[0].details_ready());
        assert_eq!(service.get_state().await.unwrap().songs, batch.songs);
        assert!(service.preload().await.is_err());
        assert_eq!(cache.batch_count().await, 0);
        assert!(service
            .record_discovery_displayed(&identities(&batch.songs))
            .await
            .unwrap());
        let history = service.history().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].title, "Song 0");

        source["tracks_info"][0]["name"] = "".into();
        std::fs::write(path, serde_json::to_vec(&source).unwrap()).unwrap();
        assert!(service.discover(true).await.is_err());
        assert!(cache.current_batch.lock().await.is_none());
        assert_eq!(service.history().unwrap(), history);
    }

    #[tokio::test]
    async fn reusing_a_failed_batch_repairs_information_without_resetting_its_session() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let mut songs = service.discover(false).await.unwrap().songs;
        let ids = identities(&songs);
        for song in &mut songs {
            song.detail_error = Some("temporary failure".into());
            song.title = "unavailable".into();
            song.artist_names.clear();
            song.cover_data_uri = None;
            song.real_metadata = None;
        }
        *cache.current_batch.lock().await = Some(songs);
        cache.discovery_session.lock().await.replacement_used = 1;
        cache.discovery_session.lock().await.round_displayed = true;
        let epoch = cache.current_batch_epoch();
        let content_revision = cache.current_batch_revision();
        let reopened = service.discover(false).await.unwrap();
        assert!(!reopened.newly_selected);
        assert_eq!(reopened.songs.len(), ids.len());
        assert!(reopened
            .songs
            .iter()
            .zip(&ids)
            .all(|(song, id)| matches_identity(song, id)));
        assert!(reopened
            .songs
            .iter()
            .all(|song| song.detail_error.is_none()));
        assert_eq!(reopened.songs[0].artist_names, vec!["Artist"]);
        assert!(reopened.songs[0].cover_data_uri.is_some());
        assert_eq!(reopened.songs[1].title, "???");
        assert_eq!(reopened.songs[1].artist_names, vec!["???"]);
        assert!(reopened.songs[1].real_metadata.is_some());
        assert_eq!(cache.current_batch_epoch(), epoch);
        assert_ne!(cache.current_batch_revision(), content_revision);
        assert_eq!(cache.discovery_session.lock().await.replacement_used, 1);
        assert!(cache.discovery_session.lock().await.round_displayed);
        assert!(service.history().unwrap().is_empty());

        service.cancel().await.unwrap();
        // Also recover failed cards stored by an older preload worker.
        let mut returned = cache.pop_batch().await.unwrap();
        returned[0].detail_error = Some("another failure".into());
        returned[0].cover_data_uri = None;
        cache.song_batches.lock().await.push(returned);
        let restored = service.discover(false).await.unwrap();
        assert_eq!(restored.songs.len(), ids.len());
        assert!(restored
            .songs
            .iter()
            .zip(&ids)
            .all(|(song, id)| matches_identity(song, id)));
        assert!(restored.songs[0].detail_error.is_none());
        assert!(restored.songs[0].cover_data_uri.is_some());
        assert_eq!(cache.discovery_session.lock().await.replacement_used, 1);
        assert!(cache.discovery_session.lock().await.round_displayed);
    }

    #[tokio::test]
    async fn failed_cancelled_batch_repair_preserves_reuse_and_replacement_budget_for_retry() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let mut songs = service.discover(false).await.unwrap().songs;
        let original = songs.clone();
        for song in &mut songs {
            song.detail_error = Some("temporary failure".into());
        }
        *cache.current_batch.lock().await = Some(songs.clone());
        cache.discovery_session.lock().await.replacement_used = 1;
        cache.discovery_session.lock().await.round_displayed = true;
        service.cancel().await.unwrap();

        let path = fixture.0.join("Spotify/playlist/source.json");
        let mut source: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for track in source["tracks_info"].as_array_mut().unwrap() {
            track["name"] = "".into();
        }
        std::fs::write(&path, serde_json::to_vec(&source).unwrap()).unwrap();
        assert!(service.discover(false).await.is_err());
        assert!(cache.current_batch.lock().await.is_none());
        assert_eq!(cache.batch_count().await, 1);
        assert_eq!(cache.song_batches.lock().await[0], songs);
        assert_eq!(cache.discovery_session.lock().await.replacement_used, 1);
        assert!(cache.discovery_session.lock().await.round_displayed);

        fixture.source();
        let restored = service.discover(false).await.unwrap();
        assert_eq!(restored.songs, original);
        assert_eq!(cache.discovery_session.lock().await.replacement_used, 1);
        assert!(cache.discovery_session.lock().await.round_displayed);
        assert_eq!(cache.batch_count().await, 0);
    }

    #[tokio::test]
    async fn aborting_preload_releases_the_worker_and_does_not_publish_partial_cards() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let cover = fixture.0.join("cover.png").to_string_lossy().into_owned();
        let lock = cache.image_request_lock(&cover).await;
        let cover_guard = lock.lock().await;
        let worker = tokio::spawn({
            let service = service.clone();
            async move { service.preload().await }
        });
        tokio::task::yield_now().await;
        assert!(cache.is_preloading());
        assert_eq!(cache.batch_count().await, 0);
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
        assert!(!cache.is_preloading());
        drop(cover_guard);
        service.preload().await.unwrap();
        assert_eq!(cache.batch_count().await, 2);
    }

    #[tokio::test]
    async fn changing_discovery_counts_cancels_blocked_old_preload_and_prepares_latest_settings() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let cover = fixture.0.join("cover.png").to_string_lossy().into_owned();
        let lock = cache.image_request_lock(&cover).await;
        let _cover_guard = lock.lock().await;
        let worker = tokio::spawn({
            let service = service.clone();
            async move { service.preload().await }
        });
        tokio::task::yield_now().await;
        assert!(cache.is_preloading());
        assert_eq!(cache.batch_count().await, 0);

        // The old cover remains blocked. New settings use another local cover,
        // proving generation invalidation drops the old in-flight preparation.
        let next_cover = fixture.0.join("next-cover.png");
        std::fs::write(&next_cover, b"\x89PNG\r\n\x1a\nnext").unwrap();
        let path = fixture.0.join("Spotify/playlist/source.json");
        let mut source: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for track in source["tracks_info"].as_array_mut().unwrap() {
            track["coverUrl"] = next_cover.to_string_lossy().as_ref().into();
        }
        std::fs::write(&path, serde_json::to_vec(&source).unwrap()).unwrap();
        fixture.configure(|setting| {
            setting.normal_song_count = 1;
            setting.mystery_songs_enabled = false;
            setting.preload_batch_count = 1;
        });
        cache.invalidate().await;
        tokio::time::timeout(Duration::from_secs(1), worker)
            .await
            .expect("obsolete preparation kept waiting on its old cover")
            .unwrap()
            .unwrap();
        assert!(!cache.is_preloading());
        assert_eq!(cache.batch_count().await, 1);
        let prepared = cache.pop_batch().await.unwrap();
        assert_eq!(prepared.len(), 1);
        assert!(!prepared[0].mystery_mode);
        assert_eq!(prepared[0].album_pic_url, next_cover.to_string_lossy());
        assert!(prepared[0].cover_data_uri.is_some());
        assert!(service.history().unwrap().is_empty());
    }

    #[tokio::test]
    async fn zero_exclusion_limit_keeps_prepared_batches_and_inflight_generation() {
        for mode in [HistoryExclusion::Discovered, HistoryExclusion::Selected] {
            let fixture = Fixture::new();
            fixture.settings(false);
            fixture.source();
            fixture.exclusion(mode, 0);
            let cache = Cache::new();
            let service = fixture.service(cache.clone());
            let batch = service.discover(false).await.unwrap();
            service.preload().await.unwrap();
            let generation = cache.generation();
            let queued = cache.song_batches.lock().await.clone();
            let identities = identities(&batch.songs);
            assert!(service
                .record_discovery_displayed(&identities)
                .await
                .unwrap());
            service.record_selection(&identities[0]).await.unwrap();
            assert_eq!(cache.generation(), generation);
            assert_eq!(*cache.song_batches.lock().await, queued);
            assert!(!service.get_state().await.unwrap().exclusion_enabled);
        }
    }

    #[tokio::test]
    async fn host_notification_keeps_cancel_from_overtaking_discovery() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let guard = cache.operation.lock().await;
        let batch = service.discover_in_operation(false, &guard).await.unwrap();
        let cancellation = service.cancel();
        tokio::pin!(cancellation);
        tokio::select! {
            biased;
            _ = &mut cancellation => panic!("cancel overtook the host notification"),
            _ = tokio::task::yield_now() => {}
        }
        assert_eq!(*cache.current_batch.lock().await, Some(batch.songs));
        drop(guard);
        cancellation.await.unwrap();
        assert!(cache.current_batch.lock().await.is_none());
    }

    #[tokio::test]
    async fn corrupt_and_empty_source_errors_keep_actionable_distinct_messages() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let source_path = fixture.0.join("Spotify/playlist/source.json");
        std::fs::write(&source_path, br#"{"song_ids":{}}"#).unwrap();
        let service = fixture.service(Cache::new());
        assert_eq!(
            service.discover(false).await.err().unwrap(),
            "本地歌单缓存不可用，请到歌单页更新此歌单"
        );
        std::fs::write(source_path, br#"{"song_ids":[]}"#).unwrap();
        assert_eq!(
            service.discover(false).await.err().unwrap(),
            "歌单没有可发现的歌曲，请更新歌单或选择其他歌单"
        );
    }

    #[tokio::test]
    async fn playback_rejects_a_different_source_and_uses_trusted_cached_filename() {
        let fixture = Fixture::new();
        let cache = Cache::new();
        cache
            .set_current_batch(vec![SongCardDto {
                song_id: "hash".into(),
                platform: "KugouMusic".into(),
                source_id: "source".into(),
                source_kind: "playlist".into(),
                filename: "trusted name".into(),
                ..Default::default()
            }])
            .await;
        let service = fixture.service(cache);
        let mut args = PlaySongArgs {
            song_id: "hash".into(),
            platform: "KugouMusic".into(),
            source_id: "other".into(),
            source_kind: "playlist".into(),
            filename: "untrusted".into(),
        };
        assert!(service.playback_target(&args).await.is_err());
        args.source_id = "source".into();
        let target = service.playback_target(&args).await.unwrap();
        use base64::{engine::general_purpose::STANDARD, Engine};
        let payload = STANDARD
            .decode(target.strip_prefix("kugou://play?p=").unwrap())
            .unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(payload["Files"][0]["filename"], "trusted name.mp3");
        assert_eq!(payload["Files"][0]["hash"], "hash");
    }

    fn identities(songs: &[SongCardDto]) -> Vec<PlaySongArgs> {
        songs
            .iter()
            .map(|song| PlaySongArgs {
                song_id: song.song_id.clone(),
                platform: song.platform.clone(),
                source_id: song.source_id.clone(),
                source_kind: song.source_kind.clone(),
                filename: String::new(),
            })
            .collect()
    }

    #[tokio::test]
    async fn public_music_platforms_connect_local_discovery_history_and_playback_lifecycle() {
        for (platform, kind, source_id, song_ids, playback_prefix) in [
            (
                crate::platforms::names::KUWO,
                SourceKind::Playlist,
                "7065314237",
                ["228908", "228909"],
                "https://www.kuwo.cn/play_detail/",
            ),
            (
                crate::platforms::names::QISHUI,
                SourceKind::Album,
                "7692011978622584882",
                ["7692011978622617650", "7692011978622617651"],
                "luna://luna.com/playing?track_id=",
            ),
        ] {
            let fixture = Fixture::new();
            let settings_path = fixture.0.join("settings/music_setting.json");
            let mut setting = MusicSetting {
                normal_song_count: 1,
                mystery_songs_enabled: true,
                mystery_song_count: 1,
                preload_batch_count: 0,
                refresh_on_cancel: true,
                sources: vec![SourceConfig {
                    platform: platform.into(),
                    source_id: source_id.into(),
                    source_kind: kind.as_str().into(),
                    title: "离线来源".into(),
                    remark: String::new(),
                    updated_at: String::new(),
                    enabled: true,
                }],
                ..Default::default()
            };
            setting.save_to_path(&settings_path).unwrap();
            let snapshot = json!({
                "playlist_album_id":source_id,
                "playlist_album_name":"离线来源",
                "playlist_album_type":kind.as_str(),
                "song_ids":song_ids,
                "tracks_info":song_ids.iter().map(|id|json!({
                    "id":id,"name":format!("真实歌曲{id}"),
                    "artists":["中文歌手"],"cover_url":""
                })).collect::<Vec<_>>(),
                "cover_url":""
            });
            let store = LibraryStore::new(fixture.0.clone());
            store
                .save_playlist_json(platform, source_id, kind, &snapshot)
                .unwrap();
            let cache = Cache::new();
            let service = fixture.service(cache.clone());
            let batch = service.discover(false).await.unwrap();
            assert_eq!(batch.songs.len(), 2);
            let ordinary = batch.songs.iter().find(|song| !song.mystery_mode).unwrap();
            let mystery = batch.songs.iter().find(|song| song.mystery_mode).unwrap();
            assert_eq!(ordinary.title, format!("真实歌曲{}", ordinary.song_id));
            assert_eq!(ordinary.artist_names, ["中文歌手"]);
            assert_eq!(mystery.title, "???");
            assert_eq!(mystery.artist_names, ["???"]);
            let args = identities(&batch.songs);
            let selected = identities(std::slice::from_ref(mystery)).remove(0);
            {
                let _operation = cache.operation.lock().await;
                for args in &args {
                    assert_eq!(
                        service.playback_target(args).await.unwrap(),
                        format!("{playback_prefix}{}", args.song_id)
                    );
                }
                assert!(service.record_discovery_displayed(&args).await.unwrap());
                service.record_selection(&selected).await.unwrap();
            }
            let history = service.history.load().unwrap();
            assert_eq!(history.discovered.len(), 2);
            assert_eq!(history.selected.len(), 1);
            assert_eq!(
                history.selected[0].title,
                format!("真实歌曲{}", selected.song_id)
            );
            assert_eq!(history.selected[0].artist_names, ["中文歌手"]);
            assert!(history.discovered.iter().all(|entry| entry.title != "???"));

            service.cancel().await.unwrap();
            {
                let _operation = cache.operation.lock().await;
                assert!(service.playback_target(&selected).await.is_err());
            }
            // Reusing the same song IDs in another source must not authorize the
            // old card's source identity; the host invalidates when saving sources.
            let next_source = "999";
            setting.sources[0].source_id = next_source.into();
            let mut next_snapshot = snapshot;
            next_snapshot["playlist_album_id"] = json!(next_source);
            store
                .save_playlist_json(platform, next_source, kind, &next_snapshot)
                .unwrap();
            {
                let _operation = cache.operation.lock().await;
                setting.save_to_path(&settings_path).unwrap();
                cache.invalidate().await;
            }
            let next_batch = service.discover(false).await.unwrap();
            assert_eq!(next_batch.songs.len(), 2);
            let _operation = cache.operation.lock().await;
            assert!(service.playback_target(&selected).await.is_err());
            assert!(service
                .playback_target(&identities(&next_batch.songs)[0])
                .await
                .is_ok());
        }
    }

    #[tokio::test]
    async fn only_display_acknowledgments_count_as_discovered_and_stale_acks_are_ignored() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        fixture.exclusion(HistoryExclusion::Discovered, 200);
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        service.preload().await.unwrap();
        assert!(!service.history.path().exists());
        let batch = service.discover(false).await.unwrap();
        assert!(service.history().unwrap().is_empty());
        let mut stale = identities(&batch.songs);
        stale[0].source_id = "other".into();
        assert!(!service.record_discovery_displayed(&stale).await.unwrap());
        assert!(service
            .record_discovery_displayed(&identities(&batch.songs))
            .await
            .unwrap());
        assert_eq!(cache.batch_count().await, 0);
        let generation = cache.generation();
        assert!(service
            .record_discovery_displayed(&identities(&batch.songs))
            .await
            .unwrap());
        assert_eq!(cache.generation(), generation);
        let history = service.history().unwrap();
        assert_eq!(history.len(), 2);
        assert!(history
            .iter()
            .all(|entry| entry.discovered_at.is_some() && entry.selected_at.is_none()));
        let hidden = batch.songs.iter().find(|song| song.mystery_mode).unwrap();
        let hidden_history = history
            .iter()
            .find(|entry| entry.song_id == hidden.song_id)
            .unwrap();
        assert_eq!(
            hidden_history.title,
            hidden.real_metadata.as_ref().unwrap().title
        );
        assert_eq!(hidden_history.artist_names, ["Artist"]);
        assert_eq!(hidden.title, "???");
        service.cancel().await.unwrap();
        assert!(!service
            .record_discovery_displayed(&identities(&batch.songs))
            .await
            .unwrap());
        // The preserve-on-cancel preference takes precedence over exclusion for this returned batch.
        assert_eq!(service.discover(false).await.unwrap().songs, batch.songs);
        assert!(service
            .discover(true)
            .await
            .err()
            .unwrap()
            .contains("歌单没有可发现的歌曲"));
        service.clear_history().await.unwrap();
        assert!(service.history().unwrap().is_empty());
        assert_eq!(service.discover(false).await.unwrap().songs.len(), 2);
    }

    #[tokio::test]
    async fn selected_exclusion_ignores_unselected_candidates_and_rejects_forged_sources() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        fixture.exclusion(HistoryExclusion::Selected, 200);
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        service.preload().await.unwrap();
        let batch = service.discover(false).await.unwrap();
        let ids = identities(&batch.songs);
        service.record_discovery_displayed(&ids).await.unwrap();
        assert_eq!(cache.batch_count().await, 1);
        let mut forged = ids[0].clone();
        forged.source_kind = "album".into();
        assert!(service.record_selection(&forged).await.is_err());
        assert!(service.history.load().unwrap().selected.is_empty());
        service.record_selection(&ids[0]).await.unwrap();
        assert_eq!(cache.batch_count().await, 0);
        cache.release_current_batch().await;
        let next = service.discover(false).await.unwrap();
        assert_eq!(next.songs.len(), 1);
        assert_ne!(next.songs[0].song_id, ids[0].song_id);
        assert_eq!(service.history.load().unwrap().selected.len(), 1);
    }

    #[tokio::test]
    async fn presented_batch_is_recorded_once_and_never_returns_in_the_next_draw() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source_many(8);
        fixture.exclusion(HistoryExclusion::Discovered, 200);
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let batch = service.discover(false).await.unwrap();
        assert_eq!(batch.songs.len(), 2);
        assert!(service.record_presented_batch().await.unwrap());
        assert_eq!(service.history().unwrap().len(), 2);
        // Re-presenting the same cards is not a second discovery.
        assert!(!service.record_presented_batch().await.unwrap());
        assert_eq!(service.history().unwrap().len(), 2);
        // Cards shown for the first time never return in the next draw.
        let shown: HashSet<_> = batch.songs.iter().map(|song| song.song_id.clone()).collect();
        let next = service.discover(true).await.unwrap();
        assert!(next.songs.iter().all(|song| !shown.contains(&song.song_id)));
        // A closed surface has no posted cards to acknowledge.
        cache.release_current_batch().await;
        assert!(!service.record_presented_batch().await.unwrap());
    }

    #[tokio::test]
    async fn ranked_weighting_uses_the_soft_band_for_the_remaining_songs() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source_many(8);
        fixture.configure(|setting| {
            setting.recent_exclusion_mode = HistoryExclusion::Discovered;
            setting.recent_exclusion_limit = 2;
            setting.weighting_mode = DiscoveryWeightingMode::Ranked;
            setting.ranked_weighting.soft_band = 2;
        });
        let sleep = std::time::Duration::from_millis(3);
        let history = crate::history::HistoryStore::new(&fixture.0);
        for id in ["0", "1", "2"] {
            history
                .record_discovered(
                    &[SongCardDto {
                        platform: "Spotify".into(),
                        song_id: id.into(),
                        source_id: "source".into(),
                        source_kind: "playlist".into(),
                        ..Default::default()
                    }],
                    200,
                )
                .unwrap();
            std::thread::sleep(sleep);
        }
        let service = fixture.service(Cache::new());
        let setting = service.settings().unwrap();
        let inputs = service.sampling_inputs(&setting).unwrap();
        // The two newest displays are hard-excluded; the older one starts the
        // soft band and unseen songs stay at the full relative weight.
        assert_eq!(
            inputs.excluded,
            HashSet::from(["2".into(), "1".into()])
        );
        assert!((inputs.weights["0"] - 500.0).abs() < 1.0);
        assert_eq!(inputs.weights["5"], 1000.0);
        assert_eq!(service.get_status().await.unwrap().remaining_songs, 6);
    }

    #[tokio::test]
    async fn selection_before_display_ack_records_candidates_and_does_not_accept_the_late_ack() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        fixture.exclusion(HistoryExclusion::Discovered, 200);
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let batch = service.discover(false).await.unwrap();
        let ids = identities(&batch.songs);
        service.record_selection(&ids[0]).await.unwrap();
        assert_eq!(service.history.load().unwrap().discovered.len(), 2);
        assert_eq!(service.history.load().unwrap().selected.len(), 1);
        cache.release_current_batch().await;
        assert!(!service.record_discovery_displayed(&ids).await.unwrap());
    }

    #[tokio::test]
    async fn failed_combined_history_commit_remains_retryable_without_advancing_display() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        fixture.configure(|s| s.discovery_weighting.enabled = true);
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let batch = service.discover(false).await.unwrap();
        let ids = identities(&batch.songs);
        std::fs::create_dir_all(service.history.path().parent().unwrap()).unwrap();
        std::fs::write(service.history.path(), b"broken history").unwrap();
        assert!(service.record_selection(&ids[0]).await.is_err());
        assert!(!cache.batch_was_displayed(&batch.songs).await);
        assert!(cache
            .discovery_session
            .lock()
            .await
            .displayed_song_ids
            .is_empty());
        assert_eq!(
            std::fs::read(service.history.path()).unwrap(),
            b"broken history"
        );
        service.history.clear().unwrap();
        service.record_selection(&ids[0]).await.unwrap();
        let before = serde_json::to_value(service.history.load().unwrap()).unwrap();
        assert_eq!(before["discovered"].as_array().unwrap().len(), 2);
        assert_eq!(before["selected"].as_array().unwrap().len(), 1);
        assert_eq!(before["weighting"]["rounds"]["Spotify"], 1);
        assert!(service.record_discovery_displayed(&ids).await.unwrap());
        assert_eq!(
            serde_json::to_value(service.history.load().unwrap()).unwrap(),
            before
        );
    }

    #[tokio::test]
    async fn refreshed_source_replaces_shared_details_without_changing_the_other_visible_batch() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        fixture.configure(|s| {
            s.hand_discovery.enabled = true;
            s.normal_song_count = 1;
            s.mystery_songs_enabled = false;
        });
        let cache = Cache::new();
        let hand_cache = Cache::independent(&cache);
        let main = fixture.service(cache);
        let hand = DiscoveryService::for_hand(&fixture.0, hand_cache);
        let before = main.discover(false).await.unwrap();
        let mut raw = main
            .store
            .load_json("Spotify", "source", SourceKind::Playlist)
            .unwrap();
        for row in raw["tracks_info"].as_array_mut().unwrap() {
            row["name"] = json!("Updated source title");
        }
        main.store
            .save_playlist_json("Spotify", "source", SourceKind::Playlist, &raw)
            .unwrap();
        let next = hand.discover(true).await.unwrap();
        assert_eq!(next.songs[0].title, "Updated source title");
        assert_eq!(main.discover(false).await.unwrap().songs, before.songs);
        assert_eq!(
            main.discover(true).await.unwrap().songs[0].title,
            "Updated source title"
        );
    }

    #[tokio::test]
    async fn selected_mystery_song_is_revealed_only_in_history() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let service = fixture.service(Cache::new());
        let batch = service.discover(false).await.unwrap();
        let mystery = batch.songs.iter().find(|song| song.mystery_mode).unwrap();
        let args = identities(std::slice::from_ref(mystery)).remove(0);
        service.record_selection(&args).await.unwrap();
        let snapshot = service.history.load().unwrap();
        let selected = &snapshot.selected[0];
        assert_eq!(selected.title, mystery.real_metadata.as_ref().unwrap().title);
        assert_eq!(selected.artist_names, ["Artist"]);
        assert!(snapshot.discovered.iter().all(|entry| entry.title != "???"));
        let payload = serde_json::to_value(mystery).unwrap();
        assert_eq!(payload["name"], "???");
        assert_eq!(payload["artistNames"], json!(["???"]));
        assert!(payload.get("realMetadata").is_none());
    }

    #[tokio::test]
    async fn old_mystery_history_is_repaired_from_source_without_new_events_or_counts() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let service = fixture.service(Cache::new());
        let hidden = SongCardDto {
            song_id: "a".into(),
            platform: "Spotify".into(),
            source_id: "source".into(),
            source_kind: "playlist".into(),
            title: "???".into(),
            artist_names: vec!["???".into()],
            mystery_mode: true,
            ..Default::default()
        };
        service
            .history
            .record_discovered(std::slice::from_ref(&hidden), 200)
            .unwrap();
        service.history.record_selected(&hidden, 200).unwrap();
        let before = service.history.load().unwrap();
        assert_eq!(service.repair_history_metadata(100).await.unwrap(), 2);
        let after = service.history.load().unwrap();
        assert_eq!(after.discovered.len(), before.discovered.len());
        assert_eq!(after.selected.len(), before.selected.len());
        assert_eq!(
            after.discovered[0].discovered_at,
            before.discovered[0].discovered_at
        );
        assert_eq!(
            after.selected[0].selected_at,
            before.selected[0].selected_at
        );
        assert_eq!(after.selected[0].title, "A");
        assert_eq!(after.discovered[0].artist_names, ["Artist"]);
        assert_eq!(service.repair_history_metadata(100).await.unwrap(), 0);
        assert_eq!(service.history().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn missing_sources_keep_legacy_history_readable() {
        let fixture = Fixture::new();
        fixture.settings(false);
        let service = fixture.service(Cache::new());
        service
            .history
            .record_selected(
                &SongCardDto {
                    song_id: "a".into(),
                    platform: "Spotify".into(),
                    source_id: "missing".into(),
                    source_kind: "playlist".into(),
                    title: "???".into(),
                    mystery_mode: true,
                    ..Default::default()
                },
                200,
            )
            .unwrap();
        let before = std::fs::read(service.history.path()).unwrap();
        assert_eq!(service.repair_history_metadata(100).await.unwrap(), 0);
        assert_eq!(std::fs::read(service.history.path()).unwrap(), before);
        assert_eq!(service.history().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn history_repair_respects_the_requested_song_limit() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let service = fixture.service(Cache::new());
        let songs = ["a", "b"].map(|id| SongCardDto {
            song_id: id.into(),
            platform: "Spotify".into(),
            source_id: "source".into(),
            source_kind: "playlist".into(),
            title: "???".into(),
            artist_names: vec!["???".into()],
            mystery_mode: true,
            ..Default::default()
        });
        service.history.record_discovered(&songs, 200).unwrap();
        assert_eq!(service.repair_history_metadata(0).await.unwrap(), 0);
        assert_eq!(service.repair_history_metadata(1).await.unwrap(), 1);
        assert_eq!(
            service
                .history()
                .unwrap()
                .iter()
                .filter(|row| row.title == "???")
                .count(),
            1
        );
        assert_eq!(service.repair_history_metadata(1).await.unwrap(), 1);
        assert!(service
            .history()
            .unwrap()
            .iter()
            .all(|row| row.title != "???"));
    }

    #[tokio::test]
    async fn batch_timeout_keeps_ready_details_when_covers_are_slow() {
        use std::{io::Read, net::TcpListener};
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let url = format!("http://{}/cover", server.local_addr().unwrap());
        let thread = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(1);
            while std::time::Instant::now() < deadline {
                if let Ok((mut stream, _)) = server.accept() {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .unwrap();
                    let mut request = [0; 2048];
                    let _ = stream.read(&mut request);
                    std::thread::sleep(Duration::from_millis(100));
                    return;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let path = fixture.0.join("Spotify/playlist/source.json");
        let mut raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        raw["tracks_info"][0]["coverUrl"] = url.clone().into();
        raw["tracks_info"][1]["coverUrl"] = url.into();
        std::fs::write(path, serde_json::to_vec(&raw).unwrap()).unwrap();
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let songs = service
            .prepare_with_timeout(&service.settings().unwrap(), Duration::from_millis(50))
            .await
            .unwrap();
        assert_eq!(songs.len(), 2);
        assert!(songs.iter().all(SongCardDto::details_ready));
        assert!(songs.iter().all(|song| song.cover_data_uri.is_none()));
        assert!(cache.current_batch.lock().await.is_none());
        assert_eq!(cache.batch_count().await, 0);
        assert!(!service.history.path().exists());
        thread.join().unwrap();
    }

    #[tokio::test]
    async fn deduplicated_preloads_stop_at_small_pool_without_recording_or_discarding_batches() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source_many(8);
        fixture.configure(|setting| {
            setting.deduplicate_preloaded_batches = true;
            setting.preload_batch_count = 5;
        });
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let batch = service.discover(false).await.unwrap();
        service.preload().await.unwrap();
        assert_eq!(cache.batch_count().await, 3);
        let queued = cache.song_batches.lock().await.clone();
        let all: Vec<_> = batch
            .songs
            .iter()
            .chain(queued.iter().flatten())
            .map(|song| song.song_id.clone())
            .collect();
        assert_eq!(all.len(), 8);
        assert_eq!(all.into_iter().collect::<HashSet<_>>().len(), 8);
        assert!(service.history().unwrap().is_empty());
        assert_eq!(service.get_state().await.unwrap().remaining_songs, 8);
        service.preload().await.unwrap();
        assert_eq!(*cache.song_batches.lock().await, queued);
        service.cancel().await.unwrap();
        let reopened = service.discover(false).await.unwrap();
        assert_eq!(reopened.songs, batch.songs);
    }

    #[tokio::test]
    async fn disabling_preload_deduplication_keeps_original_queue_capacity() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        service.discover(false).await.unwrap();
        service.preload().await.unwrap();
        assert_eq!(cache.batch_count().await, 2);
        assert!(service.history().unwrap().is_empty());
    }

    async fn replace(
        service: &DiscoveryService,
        cache: &Arc<Cache>,
        index: usize,
    ) -> DiscoveryStateDto {
        let state = service.get_state().await.unwrap();
        let args = identities(&state.songs).remove(index);
        let ticket = {
            let guard = cache.operation.lock().await;
            service
                .replacement_ticket_in_operation(&args, state.batch_epoch, &guard)
                .await
                .unwrap()
        };
        let ready = service.prepare_replacement(ticket).await.unwrap();
        let guard = cache.operation.lock().await;
        service
            .commit_replacement_in_operation(ready, &guard)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn replacements_reject_mystery_and_preserve_the_other_slot() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source_many(8);
        fixture.configure(|setting| setting.replacement_limit = 2);
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let original = service.discover(false).await.unwrap();
        service
            .record_discovery_displayed(&identities(&original.songs))
            .await
            .unwrap();
        assert!(original.songs[1].mystery_mode);
        {
            let args = identities(&original.songs).remove(1);
            let guard = cache.operation.lock().await;
            let result = service
                .replacement_ticket_in_operation(&args, original.state.batch_epoch, &guard)
                .await;
            assert_eq!(result.err().as_deref(), Some("神秘歌曲不能替换"));
            let unchanged = service.get_state().await.unwrap();
            assert_eq!(unchanged.songs, original.songs);
            assert_eq!(unchanged.replacements_remaining, 2);
        }
        let first = replace(&service, &cache, 0).await;
        assert_eq!(first.songs[1], original.songs[1]);
        assert!(!first.songs[0].mystery_mode);
        assert_eq!(first.replacements_remaining, 1);
        service
            .record_discovery_displayed(&identities(&first.songs))
            .await
            .unwrap();
        let second = replace(&service, &cache, 0).await;
        assert_eq!(second.songs[1], original.songs[1]);
        assert_ne!(second.songs[0].song_id, first.songs[0].song_id);
        assert_ne!(second.songs[0].song_id, original.songs[0].song_id);
        assert_eq!(second.replacements_remaining, 0);
        service.cancel().await.unwrap();
        assert_eq!(
            service
                .discover(false)
                .await
                .unwrap()
                .state
                .replacements_remaining,
            0
        );
        let state = service.get_state().await.unwrap();
        let args = identities(&state.songs).remove(0);
        let guard = cache.operation.lock().await;
        assert_eq!(
            service
                .replacement_ticket_in_operation(&args, state.batch_epoch, &guard)
                .await
                .err()
                .unwrap(),
            "本次发现的替换次数已用完"
        );
        drop(guard);
        assert_eq!(
            service
                .discover(true)
                .await
                .unwrap()
                .state
                .replacements_remaining,
            2
        );
        let history = service.history().unwrap();
        assert!(history.iter().all(|row| row.title != "???"));
        assert_eq!(history.len(), 3);
    }

    #[tokio::test]
    async fn stale_and_failed_replacements_do_not_commit_or_consume_budget() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source_many(5);
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let original = service.discover(false).await.unwrap();
        let args = identities(&original.songs).remove(0);
        let ticket = {
            let guard = cache.operation.lock().await;
            service
                .replacement_ticket_in_operation(&args, original.state.batch_epoch, &guard)
                .await
                .unwrap()
        };
        let ready = service.prepare_replacement(ticket).await.unwrap();
        service.cancel().await.unwrap();
        service.discover(false).await.unwrap();
        let guard = cache.operation.lock().await;
        assert!(service
            .commit_replacement_in_operation(ready, &guard)
            .await
            .is_err());
        drop(guard);
        assert_eq!(service.get_state().await.unwrap().replacements_remaining, 1);
        assert_eq!(service.get_state().await.unwrap().songs, original.songs);
        let state = service.get_state().await.unwrap();
        let mut ticket = {
            let guard = cache.operation.lock().await;
            service
                .replacement_ticket_in_operation(&args, state.batch_epoch, &guard)
                .await
                .unwrap()
        };
        let mut raw = ticket.source_data.raw.clone();
        for track in raw["tracks_info"].as_array_mut().unwrap() {
            track["coverUrl"] = json!(fixture.0.join("missing.png"));
        }
        ticket.source_data = Arc::new(SourceSnapshot {
            playlist: crate::core::playlist::Playlist::from_json(
                "Spotify",
                SourceKind::Playlist,
                "source",
                &raw,
            )
            .unwrap(),
            fingerprint: format!("{:x}", md5::compute(serde_json::to_vec(&raw).unwrap())),
            raw,
        });
        let candidate_id = ticket.candidate.song_id.clone();
        let error = service
            .prepare_replacement_with_diagnostics(ticket)
            .await
            .err()
            .unwrap();
        assert_eq!(error.code, "cover_load_failed");
        assert_eq!(error.candidate_id, candidate_id);
        assert_eq!(service.get_state().await.unwrap().replacements_remaining, 1);
        assert_eq!(service.get_state().await.unwrap().songs, original.songs);
    }

    #[tokio::test]
    async fn unrelated_settings_edits_allow_prepared_replacement_but_discovery_changes_reject_it() {
        for change in ["metadata", "count", "platform", "id", "kind", "disabled"] {
            let fixture = Fixture::new();
            fixture.settings(false);
            fixture.source_many(5);
            let cache = Cache::new();
            let service = fixture.service(cache.clone());
            let original = service.discover(false).await.unwrap();
            let args = identities(&original.songs).remove(0);
            let ticket = {
                let guard = cache.operation.lock().await;
                service
                    .replacement_ticket_in_operation(&args, original.state.batch_epoch, &guard)
                    .await
                    .unwrap()
            };
            let ready = service.prepare_replacement(ticket).await.unwrap();
            let replacement_id = ready.song.song_id.clone();
            fixture.configure(|settings| match change {
                "metadata" => {
                    settings.discovery_shortcut = "Ctrl+Shift+D".into();
                    settings.discovery_keybindings.up = "ArrowUp".into();
                    settings.sources[0].remark =
                        "Edited while loading".into();
                    settings.sources[0].title = "New title".into();
                    settings.sources[0].updated_at = "later".into();
                    let mut inactive = settings.sources[0].clone();
                    inactive.enabled = false;
                    inactive.source_id = "unrelated".into();
                    settings.sources.push(inactive);
                }
                "count" => settings.normal_song_count = 2,
                "platform" => settings.sources[0].platform = "QQMusic".into(),
                "id" => settings.sources[0].source_id = "another".into(),
                "kind" => settings.sources[0].source_kind = "album".into(),
                _ => settings.sources[0].enabled = false,
            });
            let guard = cache.operation.lock().await;
            let result = service.commit_replacement_in_operation(ready, &guard).await;
            drop(guard);
            if change == "metadata" {
                let state = result.unwrap();
                assert_eq!(state.songs[0].song_id, replacement_id);
                assert_eq!(state.songs[1], original.songs[1]);
                assert_eq!(state.replacements_remaining, 0);
            } else {
                assert_eq!(
                    result.unwrap_err(),
                    "歌曲来源已改变，请重新发现歌曲",
                    "{change}"
                );
                assert_eq!(*cache.current_batch.lock().await, Some(original.songs));
                assert_eq!(cache.discovery_session.lock().await.replacement_used, 0);
            }
        }
    }

    #[tokio::test]
    async fn preview_never_changes_real_batch_preloads_history_weights_or_replacement_budget() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source_many(8);
        fixture.configure(|setting| {
            setting.discovery_weighting.enabled = true;
            setting.replacement_limit = 3;
        });
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let batch = service.discover(false).await.unwrap();
        service
            .record_discovery_displayed(&identities(&batch.songs))
            .await
            .unwrap();
        service.preload().await.unwrap();
        let history = std::fs::read(service.history.path()).unwrap();
        let weights = std::fs::read(fixture.0.join("history/discovery_history.json")).unwrap();
        let queued = cache.song_batches.lock().await.clone();
        let state = service.get_state().await.unwrap();
        let generation = cache.generation();
        let mut draft = service.settings().unwrap();
        draft.normal_song_count = 5;
        let preview = service.prepare_preview(&draft).await.unwrap();
        assert!(preview.preview);
        assert_eq!(preview.songs.len(), 6);
        assert_eq!(service.get_state().await.unwrap(), state);
        assert_eq!(cache.generation(), generation);
        assert_eq!(*cache.song_batches.lock().await, queued);
        assert_eq!(std::fs::read(service.history.path()).unwrap(), history);
        assert_eq!(
            std::fs::read(fixture.0.join("history/discovery_history.json")).unwrap(),
            weights
        );
    }

    #[tokio::test]
    async fn only_new_display_batches_advance_weight_rounds_and_replacements_record_without_advancing(
    ) {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source_many(8);
        fixture.configure(|setting| setting.discovery_weighting.enabled = true);
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        service.preload().await.unwrap();
        assert!(!fixture.0.join("history/discovery_history.json").exists());
        let batch = service.discover(false).await.unwrap();
        service
            .record_discovery_displayed(&identities(&batch.songs))
            .await
            .unwrap();
        let path = fixture.0.join("history/discovery_history.json");
        let before = std::fs::read(&path).unwrap();
        service.cancel().await.unwrap();
        let restored = service.discover(false).await.unwrap();
        service
            .record_discovery_displayed(&identities(&restored.songs))
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let replacement = replace(&service, &cache, 0).await;
        service
            .record_discovery_displayed(&identities(&replacement.songs))
            .await
            .unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(snapshot["weighting"]["rounds"]["Spotify"], 1);
        assert_eq!(snapshot["weighting"]["songs"].as_object().unwrap().len(), 3);
        service.discover(true).await.unwrap();
        let next = service.get_state().await.unwrap();
        service
            .record_discovery_displayed(&identities(&next.songs))
            .await
            .unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(snapshot["weighting"]["rounds"]["Spotify"], 2);
    }

    #[tokio::test]
    async fn pool_count_is_unique_after_exclusion_but_ignores_preload_reservations_and_zero_scope()
    {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        fixture.exclusion(HistoryExclusion::Discovered, 1);
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        service.preload().await.unwrap();
        assert_eq!(service.get_state().await.unwrap().remaining_songs, 2);
        let batch = service.discover(false).await.unwrap();
        service
            .record_discovery_displayed(&identities(&batch.songs))
            .await
            .unwrap();
        assert_eq!(service.get_state().await.unwrap().remaining_songs, 1);
        fixture.exclusion(HistoryExclusion::Discovered, 0);
        assert_eq!(service.get_state().await.unwrap().remaining_songs, 2);
        assert!(!service.get_state().await.unwrap().exclusion_enabled);
        assert_eq!(service.history().unwrap().len(), 2);
        fixture.exclusion(HistoryExclusion::Discovered, 10000);
        assert_eq!(service.get_state().await.unwrap().remaining_songs, 0);
        assert_eq!(
            service.discover(true).await.err().unwrap(),
            "歌单没有可发现的歌曲，请更新歌单或选择其他歌单"
        );
    }

    #[tokio::test]
    async fn lightweight_status_keeps_the_batch_revision_and_replacement_budget() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        fixture.exclusion(HistoryExclusion::Discovered, 1);
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        let batch = service.discover(false).await.unwrap();
        let revision = cache.current_batch_revision();
        cache.discovery_session.lock().await.replacement_used = 1;
        service
            .record_discovery_displayed(&identities(&batch.songs))
            .await
            .unwrap();
        let status = service.get_status().await.unwrap();
        assert_eq!(status.remaining_songs, 1);
        assert_eq!(status.replacements_remaining, 0);
        assert_eq!(cache.current_batch_revision(), revision);
        assert!(serde_json::to_value(&status)
            .unwrap()
            .get("songs")
            .is_none());
        let complete = service.get_state().await.unwrap();
        assert_eq!(complete.remaining_songs, status.remaining_songs);
        assert_eq!(complete.songs.len(), batch.songs.len());
        assert!(complete.songs[0].cover_data_uri.is_some());
    }

    #[tokio::test]
    async fn paged_history_covers_use_real_mystery_cover_and_do_not_inline_images_into_history() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let cache = Cache::new();
        let service = fixture.service(cache);
        let batch = service.discover(false).await.unwrap();
        service
            .record_discovery_displayed(&identities(&batch.songs))
            .await
            .unwrap();
        let rows = service.history().unwrap();
        assert!(rows
            .iter()
            .all(|row| row.cover_data_uri.is_none() && !row.cover_url.is_empty()));
        let ids: Vec<_> = rows
            .iter()
            .map(|row| HistoryIdentity {
                platform: row.platform.clone(),
                song_id: row.song_id.clone(),
            })
            .collect();
        let covers = service.history_covers(&ids).await.unwrap();
        assert!(covers.iter().all(|cover| cover
            .cover_data_uri
            .as_ref()
            .unwrap()
            .starts_with("data:image/png")));
        assert!(!std::fs::read_to_string(service.history.path())
            .unwrap()
            .contains("base64"));
        assert!(service
            .history_covers(&[HistoryIdentity {
                platform: "Spotify".into(),
                song_id: "unknown".into()
            }])
            .await
            .is_err());
        assert!(service
            .history_covers(&vec![ids[0].clone(); 65])
            .await
            .is_err());
    }

    #[tokio::test]
    async fn history_thumbnails_reuse_content_after_restart_and_preserve_existing_originals() {
        let fixture = Fixture::new();
        fixture.settings(false);
        fixture.source();
        let service = fixture.service(Cache::new());
        let batch = service.discover(false).await.unwrap();
        service.record_discovery_displayed(&identities(&batch.songs)).await.unwrap();
        let ids: Vec<_> = service.history().unwrap().into_iter().map(|row| HistoryIdentity {
            platform: row.platform, song_id: row.song_id,
        }).collect();
        let root = fixture.0.join("history/covers");
        let mut source = b"\xff\xd8\xff\x01".to_vec();
        source.resize(256, 42);
        for id in &ids {
            crate::image_cache::save_library_cover(&root, &library_key(&id.platform, "song", &id.song_id), &source).unwrap();
        }
        let encode = |_: &[u8], edge| {
            assert_eq!(edge, 160);
            Some(b"\xff\xd8\xff\x02".to_vec())
        };
        let first = service.history_thumbnails(&ids, encode).await.unwrap();
        let variants = || std::fs::read_dir(&root).unwrap().flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("history-thumb-v1-")).count();
        tokio::time::timeout(Duration::from_secs(2), async {
            while variants() != 1 { tokio::time::sleep(Duration::from_millis(10)).await; }
        }).await.unwrap();
        let restarted = fixture.service(Cache::new());
        let warm = restarted.history_thumbnails(&ids, |_, _| panic!("cached artwork was encoded again")).await.unwrap();
        assert_eq!(serde_json::to_value(&first).unwrap(), serde_json::to_value(warm).unwrap());
        assert_eq!(variants(), 1);
        let legacy = restarted.history_covers(&ids).await.unwrap();
        assert!(legacy.iter().zip(&first).all(|(original, thumb)| original.cover_data_uri.as_ref().unwrap().len() > thumb.cover_data_uri.as_ref().unwrap().len()));
        source[4] = 10;
        crate::image_cache::save_library_cover(&root, &library_key(&ids[0].platform, "song", &ids[0].song_id), &source).unwrap();
        let changed = restarted.history_thumbnails(&ids[..1], |_, _| Some(b"\xff\xd8\xff\x03".to_vec())).await.unwrap();
        assert_ne!(changed[0].cover_data_uri, first[0].cover_data_uri);
        tokio::time::timeout(Duration::from_secs(2), async {
            while variants() != 2 { tokio::time::sleep(Duration::from_millis(10)).await; }
        }).await.unwrap();
        assert_eq!(variants(), 2);
        crate::image_cache::clear_history_thumbnails(&root).unwrap();
        assert_eq!(variants(), 0);
        assert!(restarted.history_covers(&ids).await.unwrap().iter().all(|cover| cover.cover_data_uri.is_some()));
    }

    #[tokio::test]
    async fn cached_history_covers_do_not_rewrite_history_or_restore_rows_cleared_during_preparation() {
        use std::{future::Future, task::Poll};
        let fixture = Fixture::new(); fixture.settings(false); fixture.source();
        let cache = Cache::new(); let service = fixture.service(cache.clone());
        let batch = service.discover(false).await.unwrap();
        service.record_discovery_displayed(&identities(&batch.songs)).await.unwrap();
        let ids: Vec<_> = service.history().unwrap().iter().map(|row| HistoryIdentity { platform: row.platform.clone(), song_id: row.song_id.clone() }).collect();
        let first = service.history_covers(&ids).await.unwrap();
        let before = std::fs::read(service.history.path()).unwrap();
        let warm = service.history_covers(&ids).await.unwrap();
        assert_eq!(serde_json::to_value(first).unwrap(), serde_json::to_value(&warm).unwrap());
        assert_eq!(std::fs::read(service.history.path()).unwrap(), before);
        let guard = cache.operation.lock().await;
        let mut pending = Box::pin(service.history_covers(&ids));
        std::future::poll_fn(|cx| { assert!(matches!(pending.as_mut().poll(cx), Poll::Pending)); Poll::Ready(()) }).await;
        service.history.clear().unwrap(); drop(guard);
        let removed = pending.await.unwrap();
        assert!(removed.iter().all(|cover| cover.cover_data_uri.is_none()));
        assert!(service.history().unwrap().is_empty());
    }
}
