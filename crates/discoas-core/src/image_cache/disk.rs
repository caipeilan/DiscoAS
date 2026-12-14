use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::{Duration, SystemTime},
};

use crate::platforms::SongDetail;

const MARKER: &str = ".discoas-cache";
const SIGNATURE: &[u8] = b"DiscoAS cover cache v1\n";
const DETAIL_MAX_BYTES: u64 = 64 * 1024;
const DETAIL_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

#[derive(serde::Deserialize, serde::Serialize)]
struct StoredDetail {
    key: String,
    saved: SystemTime,
    detail: SongDetail,
}

struct State {
    entries: HashMap<PathBuf, (u64, SystemTime)>,
    bytes: u64,
    epoch: u64,
    active: bool,
}

/// Regenerable artwork and song details with a shared budget in an owned directory.
pub struct CoverDiskCache {
    directory: PathBuf,
    limit: AtomicU64,
    state: Mutex<State>,
}

impl CoverDiskCache {
    pub fn open(directory: &Path, limit: u64) -> Result<Self, String> {
        if !directory.is_absolute() {
            return Err("缓存地址必须为绝对路径".into());
        }
        let directory = directory.join("covers-v1");
        std::fs::create_dir_all(&directory).map_err(|_| "缓存地址无法写入")?;
        let marker = directory.join(MARKER);
        if marker.exists() {
            if std::fs::read(&marker).map_err(|_| "缓存地址无法读取")? != SIGNATURE {
                return Err("缓存地址已被其他文件占用".into());
            }
        } else {
            if std::fs::read_dir(&directory)
                .map_err(|_| "缓存地址无法读取")?
                .next()
                .is_some()
            {
                return Err("缓存地址已被其他文件占用".into());
            }
            crate::storage::atomic_write(&marker, SIGNATURE).map_err(|_| "缓存地址无法写入")?;
        }
        let directory = directory.canonicalize().map_err(|_| "缓存地址无法读取")?;
        let mut state = State {
            entries: HashMap::new(),
            bytes: 0,
            epoch: 0,
            active: true,
        };
        for entry in std::fs::read_dir(&directory).map_err(|_| "缓存地址无法读取")? {
            let entry = entry.map_err(|_| "缓存地址无法读取")?;
            if !owned_name(&entry.file_name().to_string_lossy())
                || !entry.file_type().map_err(|_| "缓存地址无法读取")?.is_file()
            {
                continue;
            }
            let metadata = entry.metadata().map_err(|_| "缓存地址无法读取")?;
            state.bytes += metadata.len();
            state.entries.insert(
                entry.path(),
                (
                    metadata.len(),
                    metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                ),
            );
        }
        let cache = Self {
            directory,
            limit: AtomicU64::new(limit),
            state: Mutex::new(state),
        };
        cache.prune(&mut cache.state.lock().unwrap())?;
        Ok(cache)
    }

    pub fn epoch(&self) -> u64 {
        self.state.lock().unwrap().epoch
    }
    pub fn directory(&self) -> &Path {
        self.directory.parent().unwrap()
    }
    pub fn set_limit(&self, limit: u64) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        self.limit.store(limit, Ordering::Release);
        self.prune(&mut state)
    }
    pub fn deactivate(&self) {
        let mut state = self.state.lock().unwrap();
        state.active = false;
        state.epoch += 1;
    }
    pub fn bytes(&self) -> u64 {
        self.state.lock().unwrap().bytes
    }

    pub(crate) fn contains_cover(&self, key: &str) -> bool {
        let path = super::disk_path(&self.directory, key);
        let state = self.state.lock().unwrap();
        state.active && state.entries.contains_key(&path)
    }

    pub fn read(&self, key: &str) -> Option<Vec<u8>> {
        self.read_entry(super::disk_path(&self.directory, key), None)
            .filter(|bytes| super::image_mime(bytes).is_some())
    }

    /// Index membership is a hint only. The selected entry still needs full validation.
    pub(crate) fn contains_detail(&self, key: &str) -> bool {
        let path = super::disk_path(&self.directory, key).with_extension("song-detail");
        let state = self.state.lock().unwrap();
        state.active && state.entries.contains_key(&path)
    }

    pub(crate) fn read_detail(&self, key: &str) -> Option<SongDetail> {
        let path = super::disk_path(&self.directory, key).with_extension("song-detail");
        let entry: StoredDetail =
            serde_json::from_slice(&self.read_entry(path, Some(DETAIL_MAX_BYTES))?).ok()?;
        (entry.key == key
            && entry.saved.elapsed().ok()? < DETAIL_MAX_AGE
            && detail_is_valid(&entry.detail))
        .then_some(entry.detail)
    }

    fn read_entry(&self, path: PathBuf, maximum: Option<u64>) -> Option<Vec<u8>> {
        let mut state = self.state.lock().unwrap();
        if !state.active || self.limit.load(Ordering::Acquire) == 0 {
            return None;
        }
        let bytes = if let Some(maximum) = maximum {
            let mut bytes = Vec::new();
            std::fs::File::open(&path)
                .ok()?
                .take(maximum + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() as u64 > maximum {
                return None;
            }
            bytes
        } else {
            std::fs::read(&path).ok()?
        };
        if let Some((_, used)) = state.entries.get_mut(&path) {
            *used = SystemTime::now();
        }
        Some(bytes)
    }

    pub fn write(&self, key: &str, bytes: &[u8], epoch: u64) -> Result<(), String> {
        super::validate_cover(bytes)?;
        self.write_entry(super::disk_path(&self.directory, key), bytes, epoch)
    }

    pub(crate) fn write_detail(
        &self,
        key: String,
        detail: SongDetail,
        epoch: u64,
    ) -> Result<(), String> {
        if !detail_is_valid(&detail) {
            return Ok(());
        }
        let path = super::disk_path(&self.directory, &key).with_extension("song-detail");
        let bytes = serde_json::to_vec(&StoredDetail {
            key,
            detail,
            saved: SystemTime::now(),
        })
        .map_err(|_| "歌曲详情缓存无法编码")?;
        if bytes.len() as u64 > DETAIL_MAX_BYTES {
            return Ok(());
        }
        self.write_entry(path, &bytes, epoch)
    }

    fn write_entry(&self, path: PathBuf, bytes: &[u8], epoch: u64) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if !state.active
            || epoch != state.epoch
            || bytes.len() as u64 > self.limit.load(Ordering::Acquire)
        {
            return Ok(());
        }
        crate::storage::atomic_write(&path, bytes).map_err(|_| "缓存写入失败")?;
        if let Some((old, _)) = state
            .entries
            .insert(path, (bytes.len() as u64, SystemTime::now()))
        {
            state.bytes -= old;
        }
        state.bytes += bytes.len() as u64;
        self.prune(&mut state)
    }

    fn prune(&self, state: &mut State) -> Result<(), String> {
        while state.bytes > self.limit.load(Ordering::Acquire) {
            let Some(path) = state
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| used)
                .map(|(p, _)| p.clone())
            else {
                break;
            };
            self.remove(state, &path)?;
        }
        Ok(())
    }

    fn remove(&self, state: &mut State, path: &Path) -> Result<(), String> {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err("缓存清理失败".into()),
        }
        if let Some((bytes, _)) = state.entries.remove(path) {
            state.bytes -= bytes;
        }
        Ok(())
    }

    pub fn clear(&self) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.epoch += 1;
        for path in state.entries.keys().cloned().collect::<Vec<_>>() {
            self.remove(&mut state, &path)?;
        }
        Ok(())
    }
}

fn owned_name(name: &str) -> bool {
    name.strip_suffix(".cover")
        .or_else(|| name.strip_suffix(".song-detail"))
        .is_some_and(|hash| hash.len() == 32 && hash.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn detail_is_valid(detail: &SongDetail) -> bool {
    !detail.name.trim().is_empty() && !detail.playback_metadata.title.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn persistence_budget_clear_and_late_writes_preserve_unrelated_files() {
        let root =
            std::env::temp_dir().join(format!("discoas-disk-cache-{}", rand::random::<u64>()));
        let image = b"\xff\xd8\xffimage";
        let cache = CoverDiskCache::open(&root, image.len() as u64 * 2).unwrap();
        std::fs::write(root.join("keep.txt"), b"keep").unwrap();
        std::fs::write(root.join("covers-v1/keep.txt"), b"keep").unwrap();
        cache.write("a", image, cache.epoch()).unwrap();
        cache.write("b", image, cache.epoch()).unwrap();
        assert_eq!(cache.read("a").unwrap(), image);
        cache.write("c", image, cache.epoch()).unwrap();
        assert!(cache.read("b").is_none());
        let reopened = CoverDiskCache::open(&root, 100).unwrap();
        assert_eq!(reopened.read("a").unwrap(), image);
        let old = reopened.epoch();
        reopened.clear().unwrap();
        reopened.write("late", image, old).unwrap();
        assert_eq!(reopened.bytes(), 0);
        assert!(reopened.read("late").is_none());
        assert!(root.join("keep.txt").is_file());
        assert!(root.join("covers-v1/keep.txt").is_file());
        reopened.deactivate();
        reopened.write("closed", image, reopened.epoch()).unwrap();
        assert_eq!(reopened.bytes(), 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn covers_and_details_share_eviction_and_reject_writes_from_before_clear() {
        let root = std::env::temp_dir().join(format!("discoas-mixed-{}", rand::random::<u64>()));
        let image = b"\xff\xd8\xffimage";
        let cache = CoverDiskCache::open(&root, 4096).unwrap();
        let epoch = cache.epoch();
        let detail = SongDetail {
            name: "Track".into(),
            playback_metadata: crate::model::PlaybackMetadata {
                title: "Track".into(),
                ..Default::default()
            },
            artist_names: vec!["Artist".into()],
            album_pic_url: String::new(),
            real_window_name: "Track".into(),
        };
        cache
            .write_detail("1".into(), detail.clone(), epoch)
            .unwrap();
        let size = cache.bytes();
        assert!(size > image.len() as u64);
        cache.write("1", image, epoch).unwrap();
        assert_eq!(cache.bytes(), size + image.len() as u64);
        // Explicit ages avoid ties on filesystems with coarse timestamps.
        let cover = super::super::disk_path(&cache.directory, "1");
        let song = cover.with_extension("song-detail");
        cache
            .state
            .lock()
            .unwrap()
            .entries
            .get_mut(&cover)
            .unwrap()
            .1 = SystemTime::UNIX_EPOCH;
        cache.set_limit(size).unwrap();
        assert!(cache.read("1").is_none());
        assert_eq!(cache.read_detail("1").as_ref(), Some(&detail));
        cache
            .state
            .lock()
            .unwrap()
            .entries
            .get_mut(&song)
            .unwrap()
            .1 = SystemTime::UNIX_EPOCH;
        cache.write("1", image, epoch).unwrap();
        assert!(cache.read_detail("1").is_none());
        assert_eq!(cache.read("1").unwrap(), image);
        cache.set_limit(4096).unwrap();
        cache
            .write_detail("1".into(), detail.clone(), epoch)
            .unwrap();
        cache.clear().unwrap();
        cache.write_detail("late".into(), detail, epoch).unwrap();
        assert_eq!(cache.bytes(), 0);
        assert!(cache.read("1").is_none());
        assert!(cache.read_detail("1").is_none());
        assert!(cache.read_detail("late").is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn occupied_directory_and_invalid_images_are_rejected() {
        let root =
            std::env::temp_dir().join(format!("discoas-disk-cache-{}", rand::random::<u64>()));
        std::fs::create_dir_all(root.join("covers-v1")).unwrap();
        std::fs::write(root.join("covers-v1/keep.txt"), b"keep").unwrap();
        assert!(CoverDiskCache::open(&root, 100).is_err());
        assert!(root.join("covers-v1/keep.txt").exists());
        std::fs::remove_file(root.join("covers-v1/keep.txt")).unwrap();
        let cache = CoverDiskCache::open(&root, 0).unwrap();
        assert!(cache.write("html", b"<html>", cache.epoch()).is_err());
        cache
            .write("off", b"\xff\xd8\xffimage", cache.epoch())
            .unwrap();
        assert_eq!(cache.bytes(), 0);
        std::fs::remove_dir_all(root).unwrap();
    }
}
