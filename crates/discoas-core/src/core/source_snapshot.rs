//! Shared, immutable snapshots of the active local sources.
use super::playlist::{Playlist, SourceKind};
use crate::{storage::LibraryStore, AppResult};
use std::{
    collections::HashMap,
    io::Read,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::SystemTime,
};

pub(crate) struct SourceSnapshot {
    pub raw: serde_json::Value,
    pub playlist: Playlist,
    pub fingerprint: String,
}

pub(crate) struct SourcePool {
    pub sources: Vec<Arc<SourceSnapshot>>,
    pub song_count: usize,
    merged: Option<Playlist>,
    owner: HashMap<String, usize>,
}

impl SourcePool {
    pub(super) fn new(sources: Vec<Arc<SourceSnapshot>>) -> Self {
        let mut owner = HashMap::new();
        let merged = (sources.len() > 1).then(|| {
            let first = &sources[0].playlist;
            let mut playlist = Playlist {
                platform: first.platform.clone(), source_kind: first.source_kind,
                source_id: first.source_id.clone(), title: first.title.clone(), song_ids: Vec::new(),
            };
            for (index, source) in sources.iter().enumerate() {
                for id in &source.playlist.song_ids {
                    if !id.is_empty() && !owner.contains_key(id) {
                        owner.insert(id.clone(), index);
                        playlist.song_ids.push(id.clone());
                    }
                }
            }
            playlist
        });
        let song_count = merged.as_ref().map_or_else(
            || sources[0].playlist.eligible_song_ids(&std::collections::HashSet::new()).len(),
            |playlist| playlist.song_ids.len(),
        );
        Self { sources, song_count, merged, owner }
    }

    pub fn playlist(&self) -> &Playlist {
        self.merged.as_ref().unwrap_or(&self.sources[0].playlist)
    }

    pub fn owner_index(&self, song_id: &str) -> usize {
        self.owner.get(song_id).copied().unwrap_or(0)
    }

    pub fn assign_source(&self, card: &mut crate::model::SongCardDto) -> usize {
        let index = self.owner_index(&card.song_id);
        let playlist = &self.sources[index].playlist;
        card.source_id.clone_from(&playlist.source_id);
        card.source_kind = playlist.source_kind.as_str().into();
        index
    }
}

#[derive(Clone, PartialEq, Eq)]
struct FileVersion {
    len: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
}
impl FileVersion {
    fn read(metadata: &std::fs::Metadata) -> Option<Self> {
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok()?,
            created: metadata.created().ok(),
        })
    }
}
#[derive(Clone)]
struct CachedSource {
    path: PathBuf,
    version: Option<FileVersion>,
    snapshot: Arc<SourceSnapshot>,
}

struct CachedPool {
    files: Vec<CachedSource>,
    pool: Arc<SourcePool>,
}

#[derive(Default)]
pub(crate) struct SourceSnapshots(Mutex<Option<CachedPool>>);
impl SourceSnapshots {
    pub fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }

    #[cfg(test)]
    pub fn load(
        &self,
        store: &LibraryStore,
        platform: &str,
        id: &str,
        kind: SourceKind,
    ) -> AppResult<Arc<SourceSnapshot>> {
        Ok(self.load_pool(store, &[(platform, id, kind)])?.sources[0].clone())
    }

    pub fn load_pool(
        &self,
        store: &LibraryStore,
        sources: &[(&str, &str, SourceKind)],
    ) -> AppResult<Arc<SourcePool>> {
        let mut cached = self.0.lock().unwrap();
        let mut files = Vec::with_capacity(sources.len());
        let mut error = None;
        for &(platform, id, kind) in sources {
            let path = store.playlist_path(platform, id, kind)?;
            match load_source(path, platform, id, kind, cached.as_ref()) {
                Ok(file) => files.push(file),
                Err(failure) => error = Some(failure),
            }
        }
        if files.is_empty() {
            return Err(error.unwrap_or_else(|| crate::AppError::NotFound("没有启用的歌单".into())));
        }
        if let Some(previous) = cached.as_ref().filter(|previous| {
            previous.files.len() == files.len() && previous.files.iter().zip(&files)
                .all(|(a, b)| Arc::ptr_eq(&a.snapshot, &b.snapshot))
        }) {
            return Ok(previous.pool.clone());
        }
        let pool = Arc::new(SourcePool::new(files.iter().map(|file| file.snapshot.clone()).collect()));
        *cached = Some(CachedPool { files, pool: pool.clone() });
        Ok(pool)
    }
}

fn load_source(path: PathBuf, platform: &str, id: &str, kind: SourceKind, cached: Option<&CachedPool>) -> AppResult<CachedSource> {
    let version = FileVersion::read(&std::fs::metadata(&path)?);
    if let Some(entry) = cached.and_then(|cached| cached.files.iter().find(|entry| {
        entry.path == path && version.is_some() && entry.version == version
    })) {
        return Ok(entry.clone());
    }
    // Use the version of the opened file so a concurrent replacement gets noticed next time.
    let mut file = std::fs::File::open(&path)?;
    let version = FileVersion::read(&file.metadata()?);
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let raw = serde_json::from_slice(&bytes)?;
    let snapshot = Arc::new(SourceSnapshot {
        playlist: Playlist::from_json(platform, kind, id, &raw)?,
        fingerprint: format!("{:x}", md5::compute(serde_json::to_vec(&raw)?)),
        raw,
    });
    Ok(CachedSource { path, version, snapshot })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::cache::Cache;
    use serde_json::json;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            Self(
                std::env::temp_dir()
                    .join(format!("discoas-source-snapshot-{}", rand::random::<u64>())),
            )
        }
        fn store(&self) -> LibraryStore {
            LibraryStore::new(&self.0)
        }
        fn save(&self, id: &str, name: &str) {
            self.store()
                .save_playlist_json(
                    "Spotify",
                    id,
                    SourceKind::Playlist,
                    &json!({"song_ids":["a"],"tracks_info":[{"id":"a","name":name}]}),
                )
                .unwrap();
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn pool_counts_each_track_once_and_keeps_the_source_that_owns_it() {
        let fixture = Fixture::new();
        fixture.save("first", "First");
        fixture.store().save_playlist_json("Spotify", "second", SourceKind::Playlist,
            &json!({"song_ids":["a","b","b"],"tracks_info":[{"id":"b","name":"Second"}]})).unwrap();
        let cache = Cache::new();
        let store = fixture.store();
        let ids = [("Spotify", "first", SourceKind::Playlist), ("Spotify", "second", SourceKind::Playlist)];
        let pool = cache.source_pool(&store, &ids).unwrap();
        assert_eq!(pool.song_count, 2);
        assert_eq!(pool.playlist().song_ids, ["a", "b"]);
        let mut card = crate::model::SongCardDto { song_id: "b".into(), ..Default::default() };
        assert_eq!(pool.assign_source(&mut card), 1);
        assert_eq!(card.source_id, "second");
        assert_eq!(pool.owner_index("a"), 0);
        assert!(Arc::ptr_eq(&pool, &cache.source_pool(&store, &ids).unwrap()));
    }

    #[test]
    fn source_versions_are_shared_and_replacement_never_mutates_captured_work() {
        let fixture = Fixture::new();
        fixture.save("source", "Old");
        let main = Cache::new();
        let hand = Cache::independent(&main);
        let load = |cache: &Cache, id: &str| {
            cache
                .source_snapshot(&fixture.store(), "Spotify", id, SourceKind::Playlist)
                .unwrap()
        };
        let before = load(&main, "source");
        assert!(Arc::ptr_eq(&before, &load(&hand, "source")));
        fixture.save("source", "New");
        let path = fixture
            .store()
            .playlist_path("Spotify", "source", SourceKind::Playlist)
            .unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap()
            + std::time::Duration::from_secs(1);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        let after = load(&hand, "source");
        assert!(!Arc::ptr_eq(&before, &after));
        assert_eq!(before.raw["tracks_info"][0]["name"], "Old");
        assert_eq!(after.raw["tracks_info"][0]["name"], "New");
        assert_ne!(before.fingerprint, after.fingerprint);
        assert!(Arc::ptr_eq(&after, &load(&main, "source")));
        fixture.save("other", "Other");
        assert_eq!(load(&main, "other").playlist.source_id, "other");
        assert_eq!(load(&main, "source").playlist.source_id, "source");
    }

    #[test]
    fn missing_or_corrupt_sources_do_not_fall_back_to_a_cached_snapshot() {
        let fixture = Fixture::new();
        fixture.save("source", "Good");
        let cache = Cache::new();
        let load =
            || cache.source_snapshot(&fixture.store(), "Spotify", "source", SourceKind::Playlist);
        let original = load().unwrap();
        let path = fixture
            .store()
            .playlist_path("Spotify", "source", SourceKind::Playlist)
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(load().is_err());
        std::fs::write(&path, b"broken JSON").unwrap();
        assert!(load().is_err());
        fixture.save("source", "Recovered");
        assert_eq!(load().unwrap().raw["tracks_info"][0]["name"], "Recovered");
        assert_eq!(original.raw["tracks_info"][0]["name"], "Good");
    }

    #[tokio::test]
    async fn batch_invalidation_reuses_source_and_source_refresh_replaces_it() {
        let fixture = Fixture::new();
        fixture.save("source", "Old");
        let cache = Cache::new();
        let hand = Cache::independent(&cache);
        let load = || {
            cache
                .source_snapshot(&fixture.store(), "Spotify", "source", SourceKind::Playlist)
                .unwrap()
        };
        let original = load();
        hand.invalidate().await;
        assert!(Arc::ptr_eq(&original, &load()));
        fixture.save("source", "Updated");
        hand.invalidate_source_snapshot();
        let updated = load();
        assert_eq!(updated.raw["tracks_info"][0]["name"], "Updated");
        assert_eq!(original.raw["tracks_info"][0]["name"], "Old");
        assert_ne!(updated.fingerprint, original.fingerprint);
    }
}
