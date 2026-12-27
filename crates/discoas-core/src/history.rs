//! Local recent discovery/selection history. Hosts supply the root and serialize writes.
//! The desktop host uses Cache::operation; no client playback is inferred from selection.
use crate::{
    error::AppResult,
    model::{CanonicalSongMetadata, HistoryMutationAction, HistoryMutationDto, SongCardDto},
    settings::music_setting::{HistoryExclusion, RankedWeighting, MAX_HISTORY_LIMIT},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub song_id: String,
    pub platform: String,
    #[serde(rename = "playlistId")]
    pub source_id: String,
    #[serde(rename = "typename")]
    pub source_kind: String,
    #[serde(rename = "name")]
    pub title: String,
    pub artist_names: Vec<String>,
    pub discovered_at: Option<u64>,
    pub selected_at: Option<u64>,
    #[serde(default)]
    pub cover_url: String,
    #[serde(default)]
    pub cover_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_data_uri: Option<String>,
}

impl HistoryEntry {
    fn from_song(song: &SongCardDto) -> Self {
        Self {
            song_id: song.song_id.clone(),
            platform: song.platform.clone(),
            source_id: song.source_id.clone(),
            source_kind: song.source_kind.clone(),
            title: song
                .real_metadata
                .as_ref()
                .map_or_else(|| song.title.clone(), |metadata| metadata.title.clone()),
            artist_names: song.real_metadata.as_ref().map_or_else(
                || song.artist_names.clone(),
                |metadata| metadata.artist_names.clone(),
            ),
            discovered_at: None,
            selected_at: None,
            cover_url: song
                .real_cover_url
                .clone()
                .unwrap_or_else(|| song.album_pic_url.clone()),
            cover_key: crate::image_cache::library_key(&song.platform, "song", &song.song_id),
            cover_data_uri: None,
        }
    }
    fn identity(&self) -> (&str, &str) {
        (&self.platform, &self.song_id)
    }
    fn latest(&self) -> u64 {
        self.discovered_at
            .unwrap_or(0)
            .max(self.selected_at.unwrap_or(0))
    }
    pub(crate) fn has_hidden_metadata(&self) -> bool {
        self.title == "???"
            || self.title == "神秘歌曲"
            || self.artist_names.iter().any(|artist| artist == "???")
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HistorySnapshot {
    pub discovered: Vec<HistoryEntry>,
    pub selected: Vec<HistoryEntry>,
    pub weighting: crate::weighting::WeightSnapshot,
}

impl HistorySnapshot {
    pub(crate) fn excluded_song_ids(
        &self,
        platform: &str,
        mode: HistoryExclusion,
        limit: u32,
    ) -> HashSet<String> {
        if limit == 0 {
            return HashSet::new();
        }
        let (entries, selected) = match mode {
            HistoryExclusion::Selected => (&self.selected, true),
            HistoryExclusion::Discovered => (&self.discovered, false),
            HistoryExclusion::Off => return HashSet::new(),
        };
        let event_time = |entry: &HistoryEntry| {
            if selected {
                entry.selected_at
            } else {
                entry.discovered_at
            }
        };
        let mut recent: Vec<_> = entries
            .iter()
            .filter(|entry| entry.platform == platform && event_time(entry).is_some())
            .collect();
        recent.sort_by_key(|entry| std::cmp::Reverse(event_time(entry).unwrap_or(0)));
        let mut seen = HashSet::new();
        recent
            .into_iter()
            .filter(|entry| !entry.song_id.is_empty() && seen.insert(entry.song_id.as_str()))
            .take(limit.min(MAX_HISTORY_LIMIT) as usize)
            .map(|entry| entry.song_id.clone())
            .collect()
    }

    /// Most recent display order used by the ranked weighting model. A later
    /// selection counts as the latest activity in `Discovered` mode.
    fn ranked_order(&self, platform: &str, mode: HistoryExclusion) -> Vec<&str> {
        match mode {
            HistoryExclusion::Off => Vec::new(),
            HistoryExclusion::Selected => {
                let mut recent: Vec<_> = self
                    .selected
                    .iter()
                    .filter(|entry| entry.platform == platform && entry.selected_at.is_some())
                    .collect();
                recent.sort_by_key(|entry| std::cmp::Reverse(entry.selected_at.unwrap_or(0)));
                let mut seen = HashSet::new();
                recent
                    .into_iter()
                    .filter(|entry| {
                        !entry.song_id.is_empty() && seen.insert(entry.song_id.as_str())
                    })
                    .map(|entry| entry.song_id.as_str())
                    .collect()
            }
            HistoryExclusion::Discovered => {
                let mut latest: HashMap<&str, u64> = HashMap::new();
                for entry in self.discovered.iter().chain(&self.selected) {
                    if entry.platform != platform || entry.song_id.is_empty() {
                        continue;
                    }
                    let time = entry.latest();
                    if time > 0 {
                        latest
                            .entry(entry.song_id.as_str())
                            .and_modify(|value| *value = (*value).max(time))
                            .or_insert(time);
                    }
                }
                let mut recent: Vec<_> = latest.into_iter().collect();
                recent.sort_by_key(|(_, time)| std::cmp::Reverse(*time));
                recent.into_iter().map(|(id, _)| id).collect()
            }
        }
    }

    /// Hard window for the ranked model: the first `limit` songs of the ranked
    /// activity order. The caller resolves `Off` to a ranking source first.
    pub(crate) fn ranked_exclusion_ids(
        &self,
        platform: &str,
        mode: HistoryExclusion,
        limit: u32,
    ) -> HashSet<String> {
        if limit == 0 {
            return HashSet::new();
        }
        self.ranked_order(platform, mode)
            .into_iter()
            .take(limit.min(MAX_HISTORY_LIMIT) as usize)
            .map(str::to_owned)
            .collect()
    }

    /// Mode-aware hard window. Ranked mode orders by the latest display or
    /// selection event and adds the soft band in `ranked_weights`.
    pub(crate) fn exclusion_ids(
        &self,
        platform: &str,
        mode: HistoryExclusion,
        limit: u32,
        ranked: bool,
    ) -> HashSet<String> {
        if ranked {
            self.ranked_exclusion_ids(platform, mode, limit)
        } else {
            self.excluded_song_ids(platform, mode, limit)
        }
    }

    /// Relative weights for the ranked model. The first `limit` songs are
    /// excluded, the next `soft_band` songs fade from zero back to full
    /// probability, and older or unseen songs stay at the baseline. Optional
    /// round-based cooling and revival multiply that baseline; neither applies
    /// to songs that were never displayed.
    pub(crate) fn ranked_weights(
        &self,
        platform: &str,
        mode: HistoryExclusion,
        limit: u32,
        config: &RankedWeighting,
        playlist_ids: &[String],
    ) -> (HashSet<String>, HashMap<String, f64>) {
        const FULL: f64 = 1000.0;
        let order = self.ranked_order(platform, mode);
        let limit = limit.min(MAX_HISTORY_LIMIT) as usize;
        let band = config.soft_band.min(MAX_HISTORY_LIMIT) as usize;
        let round = self.weighting.round(platform);
        let mut excluded = HashSet::new();
        let mut weights = HashMap::new();
        for (index, id) in order.iter().enumerate() {
            if index < limit {
                excluded.insert((*id).to_string());
                continue;
            }
            let mut weight = if band > 0 && index < limit + band {
                smoothstep((index - limit + 1) as f64 / band as f64)
            } else {
                1.0
            };
            if let Some(last) = self.weighting.last_round(platform, id) {
                let age = round.saturating_sub(last) as f64;
                if config.time_cooling {
                    let scale = config.time_cooling_batches.max(1) as f64;
                    weight *= (1.0 - config.time_cooling_strength * (-age / scale).exp())
                        .max(0.02);
                }
                if config.revival {
                    let wait = config.revival_wait as f64;
                    let span = config.revival_span.max(1) as f64;
                    weight *= 1.0
                        + config.revival_gain
                            * (1.0 - (-((age - wait).max(0.0)) / span).exp());
                }
            }
            weights.insert((*id).to_string(), (weight * FULL).max(1.0));
        }
        for id in playlist_ids {
            if id.is_empty() || excluded.contains(id) {
                continue;
            }
            weights.entry(id.clone()).or_insert(FULL);
        }
        (excluded, weights)
    }
}

fn smoothstep(value: f64) -> f64 {
    let value = value.clamp(0.0, 1.0);
    value * value * (3.0 - 2.0 * value)
}

#[derive(Debug, Clone)]
pub struct HistoryStore {
    path: PathBuf,
}

/// In-process write counter: cover preparation can skip a second disk read
/// when no history write happened while the network work ran.
static HISTORY_WRITES: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct HistoryVersion {
    len: u64,
    modified: Option<SystemTime>,
    writes: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryRead {
    pub revision: u64,
    pub entries: Option<Vec<HistoryEntry>>,
}

/// One retained view per shared discovery cache; disk JSON remains the source of truth.
#[derive(Default)]
pub(crate) struct HistoryRowsCache {
    path: PathBuf,
    version: Option<HistoryVersion>,
    revision: u64,
    entries: Vec<HistoryEntry>,
    indices: HashMap<(String, String), usize>,
}
impl HistoryRowsCache {
    pub(crate) fn invalidate(&mut self) {
        self.version = None;
        self.entries.clear();
        self.indices.clear();
    }
    fn refresh(&mut self, store: &HistoryStore) -> AppResult<HistoryVersion> {
        let version = store.version()?;
        if self.path != store.path || self.version != Some(version) {
            let entries = store.entries(MAX_HISTORY_LIMIT)?;
            if self.path != store.path || self.version.is_none() || self.entries != entries {
                self.revision += 1;
            }
            self.path = store.path.clone();
            self.version = Some(version);
            self.indices = entries.iter().enumerate().map(|(i, row)| ((row.platform.clone(), row.song_id.clone()), i)).collect();
            self.entries = entries;
        }
        Ok(version)
    }

    pub(crate) fn select(&mut self, store: &HistoryStore, wanted: &HashSet<(String, String)>) -> AppResult<(HistoryVersion, HashMap<(String, String), HistoryEntry>)> {
        let version = self.refresh(store)?;
        let rows = wanted.iter().filter_map(|id| self.indices.get(id).map(|&i| (id.clone(), self.entries[i].clone()))).collect();
        Ok((version, rows))
    }

    pub(crate) fn read(&mut self, store: &HistoryStore, known: Option<u64>) -> AppResult<HistoryRead> {
        self.refresh(store)?;
        Ok(HistoryRead {
            revision: self.revision,
            entries: (known != Some(self.revision)).then(|| self.entries.clone()),
        })
    }
}

impl HistoryStore {
    pub fn new(user_data: impl AsRef<Path>) -> Self {
        Self {
            path: user_data.as_ref().join("history/discovery_history.json"),
        }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub(crate) fn version(&self) -> AppResult<HistoryVersion> {
        let (len, modified) = match std::fs::metadata(&self.path) {
            Ok(metadata) => (metadata.len(), metadata.modified().ok()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (0, None),
            Err(error) => return Err(error.into()),
        };
        Ok(HistoryVersion {
            len,
            modified,
            writes: HISTORY_WRITES.load(Ordering::SeqCst),
        })
    }
    pub fn load(&self) -> AppResult<HistorySnapshot> {
        match std::fs::read(&self.path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(HistorySnapshot::default())
            }
            Err(error) => Err(error.into()),
        }
    }
    fn save(&self, snapshot: &mut HistorySnapshot) -> AppResult<()> {
        for row in snapshot.discovered.iter_mut().chain(&mut snapshot.selected) {
            row.cover_data_uri = None;
        }
        // Events are already ordered by recency; a compact snapshot keeps the
        // per-display rewrite proportional to the data rather than its layout.
        crate::storage::atomic_write(&self.path, &serde_json::to_vec(snapshot)?)?;
        HISTORY_WRITES.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    pub fn clear(&self) -> AppResult<()> {
        self.save(&mut HistorySnapshot::default())
    }

    /// Apply to unchanged rows only; an in-flight repair cannot undo a clear or new selection.
    /// The caller serializes this short merge with its normal history writers.
    pub(crate) fn repair_metadata(
        &self,
        repairs: &[(HistoryEntry, CanonicalSongMetadata)],
    ) -> AppResult<usize> {
        let repairs: HashMap<_, _> = repairs
            .iter()
            .map(|(original, metadata)| (original, metadata))
            .collect();
        let mut snapshot = self.load()?;
        let mut changed = 0;
        for entry in snapshot.discovered.iter_mut().chain(&mut snapshot.selected) {
            if let Some(metadata) = repairs.get(entry) {
                if entry.has_hidden_metadata() && !metadata.title.trim().is_empty() {
                    entry.title = metadata.title.clone();
                    entry.artist_names = metadata.artist_names.clone();
                    changed += 1;
                }
            }
        }
        if changed > 0 {
            self.save(&mut snapshot)?;
        }
        Ok(changed)
    }

    pub(crate) fn repair_cover_metadata(
        &self,
        snapshot: &mut HistorySnapshot,
        repairs: &[(HistoryEntry, crate::platforms::SongDetail)],
    ) -> AppResult<usize> {
        if repairs.is_empty() {
            return Ok(0);
        }
        // The caller has rechecked these original rows under its operation lock.
        let repairs: HashMap<_, _> = repairs
            .iter()
            .map(|(row, detail)| ((row.platform.as_str(), row.song_id.as_str()), detail))
            .collect();
        let mut changed = 0;
        for row in snapshot.discovered.iter_mut().chain(&mut snapshot.selected) {
            let platform = row.platform.clone();
            let song_id = row.song_id.clone();
            if let Some(detail) = repairs.get(&(platform.as_str(), song_id.as_str())) {
                if row.has_hidden_metadata() && !detail.name.trim().is_empty() {
                    row.title = detail.name.clone();
                    row.artist_names = detail.artist_names.clone();
                }
                if row.cover_url.is_empty() && !detail.album_pic_url.is_empty() {
                    row.cover_url = detail.album_pic_url.clone();
                }
                if row.cover_key.is_empty() {
                    row.cover_key =
                        crate::image_cache::library_key(&row.platform, "song", &row.song_id);
                }
                changed += 1;
            }
        }
        if changed > 0 {
            self.save(snapshot)?;
        }
        Ok(changed)
    }

    /// Compatibility entry: the argument is exclusion scope, never retention capacity.
    pub fn trim(&self, _limit: u32) -> AppResult<()> {
        let mut snapshot = self.load()?;
        let before = (snapshot.discovered.len(), snapshot.selected.len());
        normalize_snapshot(&mut snapshot);
        if before != (snapshot.discovered.len(), snapshot.selected.len()) {
            self.save(&mut snapshot)?;
        }
        Ok(())
    }
    pub fn record_discovered(&self, songs: &[SongCardDto], _limit: u32) -> AppResult<()> {
        self.record_discovered_in_round(songs, true)
    }
    pub fn record_discovered_in_round(
        &self,
        songs: &[SongCardDto],
        new_round: bool,
    ) -> AppResult<()> {
        self.record_events(songs, new_round, None).map(|_| ())
    }
    pub fn record_selected(&self, song: &SongCardDto, _limit: u32) -> AppResult<()> {
        self.record_events(&[], false, Some(song)).map(|_| ())
    }

    /// Display and selection from one accepted action share a single atomic commit.
    pub(crate) fn record_events(
        &self,
        songs: &[SongCardDto],
        new_round: bool,
        selected: Option<&SongCardDto>,
    ) -> AppResult<HistorySnapshot> {
        self.record_batch(songs, new_round, selected.as_slice())
    }

    pub(crate) fn record_batch(&self, songs: &[SongCardDto], new_round: bool, selected: &[&SongCardDto]) -> AppResult<HistorySnapshot> {
        let mut snapshot = self.load()?;
        let now = now();
        for song in songs {
            let mut entry = HistoryEntry::from_song(song);
            entry.discovered_at = Some(now);
            upsert(&mut snapshot.discovered, entry);
        }
        snapshot.weighting.displayed(songs, new_round);
        for song in selected {
            let mut entry = HistoryEntry::from_song(song);
            entry.selected_at = Some(now);
            upsert(&mut snapshot.selected, entry);
            snapshot.weighting.selected(song);
        }
        // Rows are only dropped once both lists together exceed the retention
        // limit; below it the merge, sort and identity copies would change nothing.
        if snapshot.discovered.len() + snapshot.selected.len() > MAX_HISTORY_LIMIT as usize {
            normalize_snapshot(&mut snapshot);
        }
        self.save(&mut snapshot)?;
        Ok(snapshot)
    }
    /// Exclusion is platform + song, including when the same song is in another source.
    pub fn excluded_song_ids(
        &self,
        platform: &str,
        mode: HistoryExclusion,
        limit: u32,
    ) -> AppResult<HashSet<String>> {
        if mode == HistoryExclusion::Off || limit == 0 {
            return Ok(HashSet::new());
        }
        Ok(self.load()?.excluded_song_ids(platform, mode, limit))
    }
    /// One recent display list with both timestamps; source metadata comes from the latest event.
    pub fn entries(&self, limit: u32) -> AppResult<Vec<HistoryEntry>> {
        Ok(self.load()?.into_entries(limit))
    }

    /// Validate the full selection before changing either history category.
    pub fn mutate(&self, mutation: &HistoryMutationDto) -> AppResult<()> {
        let mut snapshot = self.load()?;
        let mut weighting = std::mem::take(&mut snapshot.weighting);
        let mut rows = snapshot.into_entries(MAX_HISTORY_LIMIT);
        let existing: HashSet<_> = rows.iter().map(HistoryEntry::identity).collect();
        let requested: HashSet<_> = mutation
            .identities
            .iter()
            .map(|id| (id.platform.clone(), id.song_id.clone()))
            .collect();
        if requested.is_empty()
            || requested.len() != mutation.identities.len()
            || requested.iter().any(|id| {
                id.0.is_empty() || id.1.is_empty()
                    || !existing.contains(&(id.0.as_str(), id.1.as_str()))
            })
        {
            return Err(crate::AppError::Platform(
                "发现记录已改变，请刷新后重试".into(),
            ));
        }
        if mutation.action != HistoryMutationAction::Delete && mutation.value.is_none() {
            return Err(crate::AppError::Platform("发现记录修改无效".into()));
        }
        let timestamp = now();
        for row in &mut rows {
            if !requested.contains(&(row.platform.clone(), row.song_id.clone())) {
                continue;
            }
            match mutation.action {
                HistoryMutationAction::Delete => {
                    row.discovered_at = None;
                    row.selected_at = None;
                }
                HistoryMutationAction::Discovered => {
                    row.discovered_at = if mutation.value == Some(true) {
                        row.discovered_at.or(Some(timestamp))
                    } else { None };
                }
                HistoryMutationAction::Selected => {
                    row.selected_at = if mutation.value == Some(true) {
                        row.selected_at.or(Some(timestamp))
                    } else { None };
                }
            }
        }
        weighting.mutate(mutation);
        self.save(&mut HistorySnapshot {
            discovered: rows.iter().filter(|row| row.discovered_at.is_some()).cloned().collect(),
            selected: rows.into_iter().filter(|row| row.selected_at.is_some()).collect(),
            weighting,
        })
    }
}

impl HistorySnapshot {
    /// Merge only the identities a cover page asked for. The full page merge
    /// clones and sorts every retained row, which a 64-cover request does not need.
    #[cfg(test)]
    pub(crate) fn selected_entries(
        &self,
        wanted: &HashSet<(&str, &str)>,
    ) -> HashMap<(String, String), HistoryEntry> {
        let mut merged = HashMap::new();
        for entry in self.discovered.iter().chain(&self.selected) {
            if wanted.contains(&(entry.platform.as_str(), entry.song_id.as_str())) {
                merge_entry(&mut merged, entry.clone());
            }
        }
        merged
    }

    pub(crate) fn into_entries(self, limit: u32) -> Vec<HistoryEntry> {
        let mut merged: HashMap<(String, String), HistoryEntry> = HashMap::new();
        for entry in self.discovered.into_iter().chain(self.selected) {
            merge_entry(&mut merged, entry);
        }
        let mut merged: Vec<_> = merged.into_values().collect();
        normalize(&mut merged, limit);
        merged
    }
}

fn merge_entry(merged: &mut HashMap<(String, String), HistoryEntry>, entry: HistoryEntry) {
    let key = (entry.platform.clone(), entry.song_id.clone());
    if let Some(old) = merged.get_mut(&key) {
        let discovered = old.discovered_at.max(entry.discovered_at);
        let selected = old.selected_at.max(entry.selected_at);
        let available_metadata = if !entry.has_hidden_metadata() {
            Some((entry.title.clone(), entry.artist_names.clone()))
        } else if !old.has_hidden_metadata() {
            Some((old.title.clone(), old.artist_names.clone()))
        } else {
            None
        };
        let cover = if !entry.cover_url.is_empty() {
            (entry.cover_url.clone(), entry.cover_key.clone())
        } else {
            (old.cover_url.clone(), old.cover_key.clone())
        };
        if entry.latest() >= old.latest() {
            *old = entry;
        }
        if old.has_hidden_metadata() {
            if let Some((name, artists)) = available_metadata {
                old.title = name;
                old.artist_names = artists;
            }
        }
        old.discovered_at = discovered;
        old.selected_at = selected;
        old.cover_url = cover.0;
        old.cover_key = cover.1;
    } else {
        merged.insert(key, entry);
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn upsert(entries: &mut Vec<HistoryEntry>, mut entry: HistoryEntry) {
    if entry.has_hidden_metadata() {
        if let Some(old) = entries
            .iter()
            .find(|old| old.identity() == entry.identity() && !old.has_hidden_metadata())
        {
            entry.title = old.title.clone();
            entry.artist_names = old.artist_names.clone();
        }
    }
    entries.retain(|old| old.identity() != entry.identity());
    entries.insert(0, entry);
}
fn normalize(entries: &mut Vec<HistoryEntry>, limit: u32) {
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.latest()));
    let mut seen = HashSet::new();
    entries.retain(|entry| {
        !entry.song_id.is_empty()
            && !entry.platform.is_empty()
            && seen.insert((entry.platform.clone(), entry.song_id.clone()))
    });
    entries.truncate(limit.min(MAX_HISTORY_LIMIT) as usize);
}

fn normalize_snapshot(snapshot: &mut HistorySnapshot) {
    normalize(&mut snapshot.discovered, MAX_HISTORY_LIMIT);
    normalize(&mut snapshot.selected, MAX_HISTORY_LIMIT);
    let mut identities: HashMap<(String, String), u64> = HashMap::new();
    for row in snapshot.discovered.iter().chain(&snapshot.selected) {
        identities
            .entry((row.platform.clone(), row.song_id.clone()))
            .and_modify(|time| *time = (*time).max(row.latest()))
            .or_insert(row.latest());
    }
    let mut ordered: Vec<_> = identities.into_iter().collect();
    ordered.sort_by_key(|(_, time)| std::cmp::Reverse(*time));
    let keep: HashSet<_> = ordered
        .into_iter()
        .take(MAX_HISTORY_LIMIT as usize)
        .map(|(id, _)| id)
        .collect();
    snapshot
        .discovered
        .retain(|row| keep.contains(&(row.platform.clone(), row.song_id.clone())));
    snapshot
        .selected
        .retain(|row| keep.contains(&(row.platform.clone(), row.song_id.clone())));
    snapshot.weighting.retain(&keep);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppError;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("discoas-history-{}", rand::random::<u64>())))
        }
        fn store(&self) -> HistoryStore {
            HistoryStore::new(&self.0)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn song(id: &str, source: &str, platform: &str) -> SongCardDto {
        SongCardDto {
            song_id: id.into(),
            source_id: source.into(),
            platform: platform.into(),
            source_kind: "playlist".into(),
            title: format!("Song {id}"),
            ..Default::default()
        }
    }

    #[test]
    fn view_cache_reuses_rows_and_observes_writes_external_replacements_and_other_roots() {
        let fixture = Fixture::new();
        let store = fixture.store();
        let mut cache = HistoryRowsCache::default();
        store.record_discovered(&[song("a", "one", "Spotify")], 200).unwrap();
        let first = cache.read(&store, None).unwrap();
        let wanted = HashSet::from([("Spotify".into(), "a".into())]);
        let (_, selected) = cache.select(&store, &wanted).unwrap();
        assert_eq!(selected, store.load().unwrap().selected_entries(&HashSet::from([("Spotify", "a")])));
        assert_eq!(first.entries.unwrap()[0].song_id, "a");
        assert!(cache.read(&store, Some(first.revision)).unwrap().entries.is_none());
        cache.invalidate();
        let renewed = cache.read(&store, Some(first.revision)).unwrap();
        assert!(renewed.revision > first.revision);
        assert!(renewed.entries.is_some());
        store.clear().unwrap();
        let cleared = cache.read(&store, Some(first.revision)).unwrap();
        assert!(cleared.revision > first.revision);
        assert!(cleared.entries.unwrap().is_empty());
        assert!(cache.select(&store, &wanted).unwrap().1.is_empty());
        std::fs::write(store.path(), "broken").unwrap();
        assert!(cache.read(&store, Some(cleared.revision)).is_err());
        std::fs::write(store.path(), r#"{"discovered":[],"selected":[]}"#).unwrap();
        assert!(cache.read(&store, Some(cleared.revision)).unwrap().entries.is_none());
        let mut replacement = HistorySnapshot::default();
        let mut row = HistoryEntry::from_song(&song("external", "one", "Spotify"));
        row.discovered_at = Some(1);
        replacement.discovered.push(row);
        std::fs::write(store.path(), serde_json::to_vec(&replacement).unwrap()).unwrap();
        let replaced = cache.read(&store, Some(cleared.revision)).unwrap();
        assert!(replaced.revision > cleared.revision);
        assert_eq!(replaced.entries.unwrap()[0].song_id, "external");
        let other = Fixture::new();
        assert!(cache.read(&other.store(), None).unwrap().entries.unwrap().is_empty());
        assert_ne!(cache.path, store.path);
    }
    #[test]
    fn exclusions_cross_sources_but_not_platforms_and_persist_between_callers() {
        let fixture = Fixture::new();
        let store = fixture.store();
        store
            .record_discovered(
                &[
                    song("a", "source1", "Spotify"),
                    song("b", "source1", "Spotify"),
                ],
                2,
            )
            .unwrap();
        store
            .record_selected(&song("a", "source2", "Spotify"), 2)
            .unwrap();
        let reopened = fixture.store();
        assert_eq!(
            reopened
                .excluded_song_ids("Spotify", HistoryExclusion::Selected, 2)
                .unwrap(),
            HashSet::from(["a".into()])
        );
        assert!(reopened
            .excluded_song_ids("QQMusic", HistoryExclusion::Selected, 2)
            .unwrap()
            .is_empty());
        assert_eq!(reopened.entries(2).unwrap().len(), 2);
        let entry = reopened
            .entries(2)
            .unwrap()
            .into_iter()
            .find(|entry| entry.song_id == "a")
            .unwrap();
        assert_eq!(entry.source_id, "source2");
        assert!(entry.discovered_at.is_some() && entry.selected_at.is_some());
    }
    #[test]
    fn changing_exclusion_capacity_does_not_delete_retained_history() {
        let fixture = Fixture::new();
        let store = fixture.store();
        store
            .record_selected(&song("selected", "one", "Spotify"), 2)
            .unwrap();
        for id in ["a", "b", "c"] {
            store
                .record_discovered(&[song(id, "one", "Spotify")], 2)
                .unwrap();
        }
        assert_eq!(store.load().unwrap().discovered.len(), 3);
        store.trim(1).unwrap();
        assert_eq!(store.load().unwrap().discovered.len(), 3);
        assert_eq!(store.load().unwrap().selected[0].song_id, "selected");
        store
            .record_selected(&song("selected", "another", "Spotify"), 2)
            .unwrap();
        assert_eq!(store.load().unwrap().selected.len(), 1);
        store.clear().unwrap();
        assert!(store.entries(2).unwrap().is_empty());
    }
    #[test]
    fn corrupted_history_is_not_overwritten_silently() {
        let fixture = Fixture::new();
        let store = fixture.store();
        std::fs::create_dir_all(store.path().parent().unwrap()).unwrap();
        std::fs::write(store.path(), "broken").unwrap();
        assert!(matches!(
            store.record_selected(&song("a", "one", "Spotify"), 2),
            Err(AppError::Json(_))
        ));
        assert_eq!(std::fs::read_to_string(store.path()).unwrap(), "broken");
    }

    #[test]
    fn repairing_metadata_preserves_times_and_does_not_resurrect_cleared_or_changed_rows() {
        let fixture = Fixture::new();
        let store = fixture.store();
        let mut hidden = song("a", "one", "Spotify");
        hidden.title = "???".into();
        hidden.artist_names = vec!["???".into()];
        store.record_selected(&hidden, 200).unwrap();
        let original = store.load().unwrap().selected[0].clone();
        let metadata = CanonicalSongMetadata {
            title: "Real title".into(),
            artist_names: vec!["Real artist".into()],
        };
        let repairs = vec![(original.clone(), metadata.clone())];
        assert_eq!(store.repair_metadata(&repairs).unwrap(), 1);
        let repaired = store.load().unwrap().selected[0].clone();
        assert_eq!(repaired.selected_at, original.selected_at);
        assert_eq!(repaired.title, metadata.title);
        assert_eq!(repaired.source_id, original.source_id);
        store.clear().unwrap();
        assert_eq!(store.repair_metadata(&repairs).unwrap(), 0);
        assert!(store.load().unwrap().selected.is_empty());
        hidden.source_id = "new-source".into();
        store.record_selected(&hidden, 200).unwrap();
        assert_eq!(store.repair_metadata(&repairs).unwrap(), 0);
        assert_eq!(store.load().unwrap().selected[0].title, "???");
    }

    #[test]
    fn failed_mystery_metadata_does_not_replace_a_previously_revealed_title() {
        let fixture = Fixture::new();
        let store = fixture.store();
        let mut song = song("a", "one", "Spotify");
        song.artist_names = vec!["Artist".into()];
        store
            .record_discovered(std::slice::from_ref(&song), 200)
            .unwrap();
        song.title = "???".into();
        song.artist_names = vec!["???".into()];
        store
            .record_discovered(std::slice::from_ref(&song), 200)
            .unwrap();
        store.record_selected(&song, 200).unwrap();
        let entries = store.entries(200).unwrap();
        assert_eq!(entries[0].title, "Song a");
        assert_eq!(entries[0].artist_names, ["Artist"]);
        assert!(entries[0].discovered_at.is_some() && entries[0].selected_at.is_some());
    }

    #[test]
    fn retention_is_ten_thousand_unique_songs_shared_across_both_categories() {
        let fixture = Fixture::new();
        let store = fixture.store();
        let rows: Vec<_> = (0..MAX_HISTORY_LIMIT)
            .map(|id| {
                let mut row = HistoryEntry::from_song(&song(&id.to_string(), "one", "Spotify"));
                row.discovered_at = Some(id as u64 + 1);
                row.selected_at = Some(id as u64 + 1);
                row
            })
            .collect();
        let mut weighting = crate::weighting::WeightSnapshot::default();
        weighting.displayed(
            &(0..MAX_HISTORY_LIMIT)
                .map(|id| song(&id.to_string(), "one", "Spotify"))
                .collect::<Vec<_>>(),
            true,
        );
        store
            .save(&mut HistorySnapshot {
                discovered: rows.clone(),
                selected: rows,
                weighting,
            })
            .unwrap();
        store
            .record_discovered(&[song("new", "one", "Spotify")], 1)
            .unwrap();
        let all = store.entries(MAX_HISTORY_LIMIT).unwrap();
        assert_eq!(all.len(), 10000);
        assert!(all.iter().all(|row| row.song_id != "0"));
        assert!(all.iter().any(|row| row.song_id == "new"));
        assert_eq!(store.load().unwrap().selected.len(), 9999);
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(store.path()).unwrap()).unwrap();
        assert_eq!(raw["weighting"]["songs"].as_object().unwrap().len(), 10000);
        assert!(raw["weighting"]["songs"].get("Spotify\u{1f}0").is_none());
    }

    #[test]
    fn exclusion_limit_is_per_platform_and_zero_does_not_erase_records() {
        let fixture = Fixture::new();
        let store = fixture.store();
        store
            .record_selected(&song("a", "one", "Spotify"), 1)
            .unwrap();
        store
            .record_selected(&song("q", "one", "QQMusic"), 1)
            .unwrap();
        assert_eq!(
            store
                .excluded_song_ids("Spotify", HistoryExclusion::Selected, 1)
                .unwrap(),
            HashSet::from(["a".into()])
        );
        assert!(store
            .excluded_song_ids("Spotify", HistoryExclusion::Selected, 0)
            .unwrap()
            .is_empty());
        assert_eq!(store.entries(MAX_HISTORY_LIMIT).unwrap().len(), 2);
    }

    #[test]
    fn batch_mutations_validate_every_identity_and_edit_states_independently() {
        use crate::model::{HistoryIdentity, HistoryMutationAction as Action};
        let fixture = Fixture::new();
        let store = fixture.store();
        store
            .record_discovered(
                &[song("a", "one", "Spotify"), song("b", "one", "Spotify")],
                1,
            )
            .unwrap();
        let identities = vec![
            HistoryIdentity {
                platform: "Spotify".into(),
                song_id: "a".into(),
            },
            HistoryIdentity {
                platform: "Spotify".into(),
                song_id: "b".into(),
            },
        ];
        let before = std::fs::read(store.path()).unwrap();
        let mut invalid = identities.clone();
        invalid[1].song_id = "missing".into();
        assert!(store
            .mutate(&HistoryMutationDto {
                identities: invalid,
                action: Action::Delete,
                value: None
            })
            .is_err());
        assert_eq!(std::fs::read(store.path()).unwrap(), before);
        store
            .mutate(&HistoryMutationDto {
                identities: identities.clone(),
                action: Action::Selected,
                value: Some(true),
            })
            .unwrap();
        assert!(store
            .entries(10000)
            .unwrap()
            .iter()
            .all(|row| row.discovered_at.is_some() && row.selected_at.is_some()));
        store
            .mutate(&HistoryMutationDto {
                identities: identities.clone(),
                action: Action::Discovered,
                value: Some(false),
            })
            .unwrap();
        assert!(store
            .entries(10000)
            .unwrap()
            .iter()
            .all(|row| row.discovered_at.is_none() && row.selected_at.is_some()));
        assert!(store.load().unwrap().discovered.is_empty());
        store
            .mutate(&HistoryMutationDto {
                identities: identities.clone(),
                action: Action::Selected,
                value: Some(false),
            })
            .unwrap();
        assert!(store.entries(10000).unwrap().is_empty());
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(store.path()).unwrap()).unwrap();
        assert!(raw["weighting"]["songs"].as_object().unwrap().is_empty());
    }

    #[test]
    fn batch_mutation_handles_the_retention_limit_and_rejects_a_missing_identity_atomically() {
        use crate::model::{HistoryIdentity, HistoryMutationAction as Action};
        let fixture = Fixture::new();
        let store = fixture.store();
        let mut snapshot = HistorySnapshot::default();
        snapshot.discovered = (0..MAX_HISTORY_LIMIT).map(|index| {
            let mut entry = HistoryEntry::from_song(&song(&index.to_string(), "source", "Spotify"));
            entry.discovered_at = Some(index as u64 + 1); entry
        }).collect();
        store.save(&mut snapshot).unwrap();
        let mut mutation = HistoryMutationDto { identities: snapshot.discovered.iter().map(|row| HistoryIdentity { platform: row.platform.clone(), song_id: row.song_id.clone() }).collect(), action: Action::Selected, value: Some(true) };
        let start = std::time::Instant::now();
        store.mutate(&mutation).unwrap();
        eprintln!("10,000 history selections: {:?}", start.elapsed());
        assert!(store.entries(MAX_HISTORY_LIMIT).unwrap().iter().all(|row| row.discovered_at.is_some() && row.selected_at.is_some()));
        let before = std::fs::read(store.path()).unwrap();
        mutation.identities.last_mut().unwrap().song_id = "missing".into();
        mutation.action = Action::Delete;
        assert!(store.mutate(&mutation).is_err());
        assert_eq!(std::fs::read(store.path()).unwrap(), before);
    }

    #[test]
    fn selecting_recent_scope_uses_selection_time_after_state_edits_merge_timestamps() {
        let fixture = Fixture::new();
        let store = fixture.store();
        let mut a = HistoryEntry::from_song(&song("a", "one", "Spotify"));
        a.discovered_at = Some(100);
        a.selected_at = Some(1);
        let mut b = HistoryEntry::from_song(&song("b", "one", "Spotify"));
        b.discovered_at = Some(2);
        b.selected_at = Some(20);
        store
            .save(&mut HistorySnapshot {
                discovered: vec![a.clone(), b.clone()],
                selected: vec![a, b],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            store
                .excluded_song_ids("Spotify", HistoryExclusion::Selected, 1)
                .unwrap(),
            HashSet::from(["b".into()])
        );
        assert_eq!(
            store
                .excluded_song_ids("Spotify", HistoryExclusion::Discovered, 1)
                .unwrap(),
            HashSet::from(["a".into()])
        );
    }

    fn ranked_entry(id: &str, platform: &str, discovered: Option<u64>, selected: Option<u64>) -> HistoryEntry {
        HistoryEntry {
            song_id: id.into(),
            platform: platform.into(),
            source_id: "source".into(),
            source_kind: "playlist".into(),
            title: format!("Song {id}"),
            artist_names: Vec::new(),
            discovered_at: discovered,
            selected_at: selected,
            cover_url: String::new(),
            cover_key: String::new(),
            cover_data_uri: None,
        }
    }

    #[test]
    fn ranked_weights_order_by_latest_activity_and_ramp_the_soft_band() {
        let snapshot = HistorySnapshot {
            discovered: vec![
                ranked_entry("a", "Spotify", Some(100), None),
                ranked_entry("b", "Spotify", Some(200), Some(400)),
                ranked_entry("c", "Spotify", Some(300), None),
            ],
            selected: vec![ranked_entry("b", "Spotify", None, Some(400))],
            ..Default::default()
        };
        let playlist = ["a".to_string(), "b".into(), "c".into(), "d".into()];
        assert_eq!(
            snapshot.ranked_exclusion_ids("Spotify", HistoryExclusion::Discovered, 1),
            HashSet::from(["b".into()])
        );
        assert_eq!(
            snapshot.ranked_exclusion_ids("Spotify", HistoryExclusion::Selected, 1),
            HashSet::from(["b".into()])
        );
        let config = RankedWeighting {
            soft_band: 2,
            ..Default::default()
        };
        let (excluded, weights) = snapshot.ranked_weights(
            "Spotify",
            HistoryExclusion::Discovered,
            1,
            &config,
            &playlist,
        );
        assert_eq!(excluded, HashSet::from(["b".into()]));
        // Order b(400), c(300), a(100); the first band song is at half weight.
        assert!((weights["c"] - 500.0).abs() < 1.0);
        assert_eq!(weights["a"], 1000.0);
        assert_eq!(weights["d"], 1000.0);
    }

    #[test]
    fn ranked_time_options_skip_unseen_songs_and_never_raise_the_baseline_by_themselves() {
        let mut weighting = crate::weighting::WeightSnapshot::default();
        weighting.displayed(&[song("a", "source", "Spotify")], true);
        for _ in 0..10 {
            weighting.displayed(&[song("x", "source", "Spotify")], true);
        }
        let snapshot = HistorySnapshot {
            discovered: vec![
                ranked_entry("a", "Spotify", Some(1), None),
                ranked_entry("b", "Spotify", Some(1), None),
            ],
            weighting,
            ..Default::default()
        };
        let playlist = ["a".to_string(), "b".into(), "c".into()];
        let cooling = RankedWeighting {
            soft_band: 0,
            time_cooling: true,
            time_cooling_strength: 0.9,
            time_cooling_batches: 5,
            ..Default::default()
        };
        let (_, weights) = snapshot.ranked_weights(
            "Spotify",
            HistoryExclusion::Discovered,
            0,
            &cooling,
            &playlist,
        );
        assert!(weights["a"] < 1000.0);
        assert_eq!(weights["b"], 1000.0);
        assert_eq!(weights["c"], 1000.0);

        let revival = RankedWeighting {
            soft_band: 0,
            revival: true,
            revival_gain: 1.0,
            revival_wait: 0,
            revival_span: 5,
            ..Default::default()
        };
        let (_, weights) = snapshot.ranked_weights(
            "Spotify",
            HistoryExclusion::Discovered,
            0,
            &revival,
            &playlist,
        );
        assert!(weights["a"] > 1000.0);
        assert_eq!(weights["b"], 1000.0);
        assert_eq!(weights["c"], 1000.0);
    }
}
