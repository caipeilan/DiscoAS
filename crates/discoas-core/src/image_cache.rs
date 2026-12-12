//! Images are downloaded while preparing batches or updating a source, never while rendering a page.
use crate::core::cache::Cache;
pub mod disk;
use base64::{engine::general_purpose::STANDARD, Engine};
use once_cell::sync::Lazy;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const DISK_BUDGET: u64 = 128 * 1024 * 1024;
const HISTORY_THUMB_PREFIX: &str = "history-thumb-v1-";
const HISTORY_THUMB_EDGE: u32 = 160;
static CLIENT: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .user_agent("Mozilla/5.0")
        .build()
        .expect("image HTTP client")
});

fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    Some(if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        return None;
    })
}

pub fn data_uri(bytes: &[u8]) -> Option<String> {
    let mime = image_mime(bytes)?;
    Some(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
}

fn disk_path(root: &Path, url: &str) -> PathBuf {
    root.join(format!("{:x}.cover", md5::compute(url.as_bytes())))
}
pub fn library_key(platform: &str, kind: &str, id: &str) -> String {
    format!("{platform}/{kind}/{id}")
}
pub fn read_library_cover(root: &Path, key: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    let path = disk_path(root, key);
    read_local(&path).ok().and_then(|bytes| data_uri(&bytes))
}

pub fn library_cover_revision(root: &Path, key: &str) -> Option<String> {
    let metadata = std::fs::metadata(disk_path(root, key)).ok()?;
    let modified = metadata.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{}-{}", metadata.len(), modified.as_nanos()))
}
fn read_local(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|_| "本地封面不可读取".into())
}
fn request_url(original: &str) -> String {
    let Ok(mut url) = reqwest::Url::parse(original) else {
        return original.into();
    };
    if !url
        .host_str()
        .is_some_and(|host| host == "music.126.net" || host.ends_with(".music.126.net"))
    {
        return original.into();
    }
    let pairs: Vec<_> = url
        .query_pairs()
        .filter(|(key, _)| key != "param")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    url.set_query(None);
    url.query_pairs_mut()
        .extend_pairs(pairs)
        .append_pair("param", "640y640");
    url.into()
}
async fn download(url: &str) -> Result<Vec<u8>, String> {
    if crate::platforms::local::is_cover_reference(url) {
        let reference = url.to_string();
        return tokio::task::spawn_blocking(move || {
            crate::platforms::local::read_cover(&reference)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string());
    }
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return read_local(Path::new(url));
    }
    let bytes = CLIENT
        .get(request_url(url))
        .send()
        .await
        .map_err(|_| "封面加载失败，请稍后重试")?
        .error_for_status()
        .map_err(|_| "封面加载失败，请稍后重试")?
        .bytes()
        .await
        .map_err(|_| "封面加载失败，请稍后重试")?;
    if image_mime(&bytes).is_none() {
        return Err("封面不是支持的图片格式".into());
    }
    Ok(bytes.to_vec())
}

pub async fn prepare_song_cover(cache: &Arc<Cache>, url: &str) -> Result<Option<Arc<str>>, String> {
    if url.is_empty() {
        return Ok(None);
    }
    let image_key = memory_key(url);
    if let Some(image) = cache.get_prepared_image(&image_key).await {
        return Ok(image.data_uri.clone());
    }
    let memory_epoch = cache.image_epoch();
    // A concurrent foreground batch and background batch share a URL request.
    let lock = cache.image_request_lock(url).await;
    let _guard = lock.lock().await;
    if let Some(image) = cache.get_prepared_image(&image_key).await {
        return Ok(image.data_uri.clone());
    }
    let bytes = fetch_song_cover(cache, url, memory_epoch, true).await?;
    if crate::platforms::local::is_cover_reference(url) && image_mime(&bytes).is_none() {
        return Ok(None);
    }
    let image = cache.cache_prepared_image_at(image_key, bytes, memory_epoch).await;
    Ok(image.data_uri.clone())
}

async fn fetch_song_cover(cache: &Arc<Cache>, url: &str, memory_epoch: u64, keep_download: bool) -> Result<Vec<u8>, String> {
    let disk = cache.image_disk();
    let disk_epoch = disk.as_ref().map(|disk| disk.epoch());
    let disk_key = song_cache_key(url);
    let cached = if let Some(disk) = disk.clone() {
        let key = disk_key.clone();
        tokio::task::spawn_blocking(move || disk.read(&key)).await.ok().flatten()
    } else { None };
    Ok(match cached { Some(bytes) => bytes, None => {
        let bytes = download(url).await?;
        if let (Some(disk), Some(epoch)) = (disk.filter(|_| keep_download && cache.image_epoch() == memory_epoch), disk_epoch) {
            let data = bytes.clone();
            let _ = tokio::task::spawn_blocking(move || disk.write(&disk_key, &data, epoch)).await;
        }
        bytes
    }})
}

pub(crate) async fn history_source_cover(cache: &Arc<Cache>, url: &str, epoch: u64) -> Option<Arc<[u8]>> {
    if url.is_empty() || cache.image_epoch() != epoch {
        return None;
    }
    if let Some(bytes) = cache.get_image(url).await {
        return Some(bytes);
    }
    let lock = cache.image_request_lock(url).await;
    let _guard = lock.lock().await;
    if let Some(bytes) = cache.get_image(url).await {
        return Some(bytes);
    }
    let remote = url.starts_with("http://") || url.starts_with("https://");
    let bytes = fetch_song_cover(cache, url, epoch, remote).await.ok()?;
    image_mime(&bytes)?;
    Some(bytes.into())
}

pub(crate) async fn stored_history_source(root: &Path, key: &str) -> Option<Arc<[u8]>> {
    let path = disk_path(root, key);
    let bytes = tokio::task::spawn_blocking(move || read_local(&path)).await.ok()?.ok()?;
    image_mime(&bytes)?;
    Some(bytes.into())
}

pub type HistoryThumbnailEncoder = fn(&[u8], u32) -> Option<Vec<u8>>;
pub(crate) type HistoryThumbnailWrite = (String, Arc<[u8]>);

pub(crate) async fn history_thumbnail(
    cache: &Arc<Cache>,
    root: &Path,
    source: Arc<[u8]>,
    encode: HistoryThumbnailEncoder,
    epoch: u64,
) -> (Option<Arc<str>>, Option<HistoryThumbnailWrite>) {
    let key = format!("{HISTORY_THUMB_PREFIX}{:x}", md5::compute(&source));
    let path = root.join(format!("{key}.cover"));
    let memory = format!("{}/{key}", root.display());
    let lock = cache.image_request_lock(&memory).await;
    let _guard = lock.lock().await;
    if let Some(image) = cache.get_prepared_image(&memory).await {
        let write = (!path.is_file()).then(|| (key, image.bytes.clone()));
        return (image.data_uri.clone(), write);
    }
    let input = source.clone();
    let encoded = tokio::task::spawn_blocking(move || {
        if let Ok(bytes) = read_local(&path) {
            if image_mime(&bytes).is_some() {
                return Some((bytes, false));
            }
        }
        let bytes = encode(&input, HISTORY_THUMB_EDGE)?;
        (bytes.len() < input.len() && image_mime(&bytes).is_some()).then_some((bytes, true))
    }).await.ok().flatten();
    if let Some((bytes, needs_write)) = encoded {
        let image = cache.cache_prepared_image_at(memory, bytes, epoch).await;
        let write = needs_write.then(|| (key, image.bytes.clone()));
        (image.data_uri.clone(), write)
    } else {
        // Small or unsupported originals are still usable without retaining a second copy.
        (data_uri(&source).map(Arc::from), None)
    }
}

pub(crate) fn save_history_thumbnails(
    root: &Path,
    covers: std::collections::HashMap<String, Arc<[u8]>>,
) -> Result<(), String> {
    if covers.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    for (key, bytes) in covers {
        let path = root.join(format!("{key}.cover"));
        crate::storage::atomic_write(&path, &bytes).map_err(|e| e.to_string())?;
    }
    prune(root, Path::new(""), DISK_BUDGET).map_err(|e| e.to_string())
}

pub fn clear_history_thumbnails(root: &Path) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_name().to_str().and_then(|name| name.strip_prefix(HISTORY_THUMB_PREFIX))
            .and_then(|name| name.strip_suffix(".cover"))
            .is_some_and(|key| key.len() == 32 && key.bytes().all(|byte| byte.is_ascii_hexdigit()))
            && entry.file_type()?.is_file()
        {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

pub(crate) fn memory_key(url: &str) -> String {
    // Local files can be replaced without changing their path.
    let version = if !url.starts_with("http://") && !url.starts_with("https://") && !crate::platforms::local::is_cover_reference(url) {
        std::fs::metadata(url).ok().map(|m| format!("{}-{:?}", m.len(), m.modified().ok())).unwrap_or_default()
    } else { String::new() };
    if version.is_empty() { url.into() } else { format!("{url}/{version}") }
}

fn song_cache_key(url: &str) -> String { format!("song/{}", memory_key(url)) }

pub async fn read_library_cover_cached(cache: &Arc<Cache>, root: &Path, key: &str) -> Option<Arc<str>> {
    let revision = library_cover_revision(root, key)?;
    let image_key = format!("stored/{}/{key}/{revision}", root.display());
    if let Some(image) = cache.get_prepared_image(&image_key).await { return image.data_uri.clone(); }
    let epoch = cache.image_epoch();
    let bytes = read_local(&disk_path(root, key)).ok()?;
    cache.cache_prepared_image_at(image_key, bytes, epoch).await.data_uri.clone()
}

pub async fn refresh_library_cover(
    root: &Path,
    key: &str,
    url: &str,
    cache: &Arc<Cache>,
) -> Result<(), String> {
    if url.is_empty() {
        return Ok(());
    }
    let lock = cache.image_request_lock(url).await;
    let _guard = lock.lock().await;
    let bytes = download_library_cover(url).await?;
    save_library_cover(root, key, &bytes)?;
    cache.cache_image(url.to_string(), bytes).await;
    Ok(())
}

/// Fetch a cover without writing files or holding a host's operation lock.
pub async fn download_library_cover(url: &str) -> Result<Vec<u8>, String> {
    download(url).await
}

/// Commit already downloaded bytes after a host validates its source generation.
pub fn save_library_cover(root: &Path, key: &str, bytes: &[u8]) -> Result<(), String> {
    validate_cover(bytes)?;
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let path = disk_path(root, key);
    crate::storage::atomic_write(&path, bytes).map_err(|e| e.to_string())?;
    prune(root, &path, DISK_BUDGET).map_err(|e| e.to_string())?;
    Ok(())
}

fn validate_cover(bytes: &[u8]) -> Result<(), String> {
    if image_mime(bytes).is_none() {
        return Err("封面不是支持的图片格式".into());
    }
    Ok(())
}

/// Validate the complete group first, then scan the cache directory once instead of once per card.
pub fn save_library_covers<B: AsRef<[u8]>>(
    root: &Path,
    covers: &[(String, B)],
) -> Result<(), String> {
    for (_, bytes) in covers {
        validate_cover(bytes.as_ref())?;
    }
    if covers.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let mut keep = PathBuf::new();
    for (key, bytes) in covers {
        keep = disk_path(root, key);
        crate::storage::atomic_write(&keep, bytes.as_ref()).map_err(|e| e.to_string())?;
    }
    prune(root, &keep, DISK_BUDGET).map_err(|e| e.to_string())
}

fn prune(root: &Path, keep: &Path, budget: u64) -> std::io::Result<()> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(root)?.flatten() {
        if entry.path().extension().and_then(|s| s.to_str()) != Some("cover") {
            continue;
        }
        let metadata = entry.metadata()?;
        if metadata.is_file() {
            let original = !entry.file_name().to_string_lossy().starts_with(HISTORY_THUMB_PREFIX);
            entries.push((original, metadata.modified().ok(), metadata.len(), entry.path()));
        }
    }
    let mut total: u64 = entries.iter().map(|e| e.2).sum();
    entries.sort_by_key(|e| (e.0, e.1));
    for (_, _, size, path) in entries {
        if total <= budget {
            break;
        }
        if path != keep {
            std::fs::remove_file(path)?;
            total = total.saturating_sub(size);
        }
    }
    Ok(())
}

pub async fn read_cached_image(cache: &Arc<Cache>, url: &str) -> Option<Arc<str>> {
    let key = memory_key(url);
    if let Some(image) = cache.get_prepared_image(&key).await {
        return image.data_uri.clone();
    }
    let epoch = cache.image_epoch();
    if let Some(disk) = cache.image_disk() {
        let disk_key = song_cache_key(url);
        if let Some(bytes) = tokio::task::spawn_blocking(move || disk.read(&disk_key)).await.ok().flatten() {
            return cache.cache_prepared_image_at(key, bytes, epoch).await.data_uri.clone();
        }
    }
    // get_image intentionally has no remote fallback.
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        let bytes = read_local(Path::new(url)).ok()?;
        return cache.cache_prepared_image_at(key, bytes, epoch).await.data_uri.clone();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn song_cache_survives_restart_and_clear_does_not_fetch_while_rendering() {
        use std::io::{Read, Write};
        let root = std::env::temp_dir().join(format!("discoas-persistent-cover-{}", rand::random::<u64>()));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/cover", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|b| b == b"\r\n\r\n") {
                let mut buffer = [0; 512]; let count = stream.read(&mut buffer).unwrap();
                assert!(count > 0); request.extend_from_slice(&buffer[..count]);
            }
            let image = b"\xff\xd8\xffpersisted";
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", image.len()).unwrap();
            stream.write_all(image).unwrap();
        });
        let first = Cache::new();
        first.configure_images(Some(Arc::new(disk::CoverDiskCache::open(&root, 1024).unwrap())), 1024).await;
        let expected = prepare_song_cover(&first, &url).await.unwrap().unwrap();
        server.join().unwrap();
        let reopened = Cache::new();
        reopened.configure_images(Some(Arc::new(disk::CoverDiskCache::open(&root, 1024).unwrap())), 1024).await;
        assert_eq!(prepare_song_cover(&reopened, &url).await.unwrap().unwrap(), expected);
        reopened.clear_images().await.unwrap();
        assert!(read_cached_image(&reopened, &url).await.is_none());
        assert_eq!(reopened.image_cache_stats().await.1, 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn changed_local_cover_and_old_memory_epoch_do_not_restore_stale_data() {
        let root = std::env::temp_dir().join(format!("discoas-local-cache-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        let image = root.join("image.jpg");
        std::fs::write(&image, b"\xff\xd8\xfffirst").unwrap();
        let cache = Cache::new();
        let first = prepare_song_cover(&cache, image.to_str().unwrap()).await.unwrap().unwrap();
        std::fs::write(&image, b"\xff\xd8\xffreplacement").unwrap();
        let second = prepare_song_cover(&cache, image.to_str().unwrap()).await.unwrap().unwrap();
        assert_ne!(first, second);
        let epoch = cache.image_epoch();
        cache.clear_images().await.unwrap();
        cache.cache_prepared_image_at("late".into(), b"\xff\xd8\xffold".to_vec(), epoch).await;
        assert_eq!(cache.image_cache_stats().await.1, 0);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn rejects_html_and_false_webp_and_keeps_valid_mime() {
        assert!(data_uri(b"<html>error</html>").is_none());
        assert!(data_uri(b"RIFF1234WAVE").is_none());
        assert!(data_uri(b"\x89PNG\r\n\x1a\npayload")
            .unwrap()
            .starts_with("data:image/png;"));
        let sized = request_url("https://p1.music.126.net/cover.jpg?tag=album&param=3000y3000");
        assert_eq!(
            sized,
            "https://p1.music.126.net/cover.jpg?tag=album&param=640y640"
        );
        assert_eq!(
            request_url("https://example.com/cover?size=full"),
            "https://example.com/cover?size=full"
        );
    }

    #[test]
    fn bulk_cover_save_validates_before_writing_and_preserves_other_files() {
        let root =
            std::env::temp_dir().join(format!("discoas-bulk-covers-{}", rand::random::<u64>()));
        let valid = b"\x89PNG\r\n\x1a\nfixture".to_vec();
        assert!(save_library_covers(
            &root,
            &[("a".into(), valid.clone()), ("b".into(), b"html".to_vec())]
        )
        .is_err());
        assert!(!root.exists());
        save_library_covers(&root, &[("a".into(), valid.clone()), ("b".into(), valid)]).unwrap();
        assert!(read_library_cover(&root, "a").is_some());
        assert!(read_library_cover(&root, "b").is_some());
        std::fs::write(root.join("keep.txt"), "unrelated").unwrap();
        assert!(save_library_covers::<Vec<u8>>(&root, &[]).is_ok());
        assert!(root.join("keep.txt").is_file());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cover_revisions_change_after_replace_and_disappear_after_delete() {
        let root = std::env::temp_dir().join(format!("discoas-cover-version-{}", rand::random::<u64>()));
        assert!(library_cover_revision(&root, "key").is_none());
        let bytes = b"\x89PNG\r\n\x1a\nfixture";
        save_library_cover(&root, "key", bytes).unwrap();
        let first = library_cover_revision(&root, "key").unwrap();
        assert_eq!(library_cover_revision(&root, "key").as_ref(), Some(&first));
        save_library_cover(&root, "key", &[bytes.as_slice(), b"more"].concat()).unwrap();
        assert_ne!(library_cover_revision(&root, "key").as_ref(), Some(&first));
        std::fs::remove_file(disk_path(&root, "key")).unwrap();
        assert!(library_cover_revision(&root, "key").is_none());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn disk_keys_cannot_escape_directory_and_eviction_preserves_updated_cover() {
        let root = std::env::temp_dir().join(format!("discoas-cover-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        let keep = disk_path(&root, "https://example.test/../../bad?key=secret");
        assert_eq!(keep.parent(), Some(root.as_path()));
        std::fs::write(root.join("old.cover"), [0; 8]).unwrap();
        std::fs::write(&keep, [1; 8]).unwrap();
        std::fs::write(root.join("unrelated.txt"), [2; 8]).unwrap();
        prune(&root, &keep, 8).unwrap();
        assert!(keep.is_file());
        assert!(!root.join("old.cover").exists());
        assert!(root.join("unrelated.txt").is_file());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    async fn simultaneous_batches_share_one_cover_request_and_reuse_loaded_bytes() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            sync::atomic::{AtomicUsize, Ordering},
            time::Instant,
        };
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let url = format!("http://{}/cover.png", server.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        let thread = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if let Ok((mut stream, _)) = server.accept() {
                    // Accepted sockets can inherit the listener's nonblocking
                    // mode on Windows. Consume the complete HTTP request before
                    // replying and closing, otherwise unread bytes can cause RST.
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .unwrap();
                    let mut request = Vec::new();
                    let mut chunk = [0u8; 512];
                    while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                        let length = stream.read(&mut chunk).expect("read fixture HTTP header");
                        assert!(length > 0, "fixture request closed before its HTTP header");
                        request.extend_from_slice(&chunk[..length]);
                        assert!(
                            request.len() <= 8 * 1024,
                            "fixture HTTP header is too large"
                        );
                    }
                    count.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(40));
                    let mut body = b"\x89PNG\r\n\x1a\nfixture".to_vec();
                    body.resize(6 * 1024 * 1024, 0);
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                    stream.write_all(&body).unwrap();
                } else {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        });
        let cache = Cache::new();
        let hand_cache = Cache::independent(&cache);
        let (a, b, c) = tokio::join!(
            prepare_song_cover(&cache, &url),
            prepare_song_cover(&hand_cache, &url),
            prepare_song_cover(&hand_cache, &url)
        );
        let expected = a.unwrap().unwrap();
        assert_eq!(cache.get_image(&url).await.unwrap().len(), 6 * 1024 * 1024);
        assert_eq!(b.unwrap().unwrap(), expected);
        assert_eq!(c.unwrap().unwrap(), expected);
        let main_image = cache.get_prepared_image(&url).await.unwrap();
        let hand_image = hand_cache.get_prepared_image(&url).await.unwrap();
        assert!(Arc::ptr_eq(&main_image, &hand_image));
        let (_, retained) = cache.image_cache_stats().await;
        assert_eq!(retained, main_image.bytes.len() + expected.len());
        assert!(retained <= 32 * 1024 * 1024);
        assert_eq!(
            prepare_song_cover(&cache, &url).await.unwrap().unwrap(),
            expected
        );
        thread.join().unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        let root =
            std::env::temp_dir().join(format!("discoas-large-cover-{}", rand::random::<u64>()));
        let bytes = cache.get_image(&url).await.unwrap();
        save_library_cover(&root, "large", &bytes).unwrap();
        assert_eq!(read_library_cover(&root, "large").unwrap(), expected.as_ref());
        let path = disk_path(&root, "large");
        assert_eq!(
            prepare_song_cover(&Cache::new(), path.to_str().unwrap())
                .await
                .unwrap()
                .unwrap(),
            expected
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// Prepare complete cover bytes before a discovery batch is presented.
pub async fn prepare_batch_covers(cache: &Arc<Cache>, songs: &mut [crate::model::SongCardDto]) {
    for song in songs.iter_mut() {
        song.cover_data_uri = None;
        song.cover_error = None;
    }
    prepare_batch_covers_until(cache, songs, None).await;
}

/// Keep the already-written cover on disk until this queued batch is consumed.
pub(crate) fn release_disk_backed_covers(cache: &Cache, songs: &mut [crate::model::SongCardDto]) {
    if let Some(disk) = cache.image_disk() {
        for song in songs {
            if song.cover_data_uri.is_some()
                && disk.contains_cover(&song_cache_key(&song.album_pic_url))
            {
                song.cover_data_uri = None;
            }
        }
    }
}

/// Keep completed covers if the discovery deadline stops outstanding requests.
pub(crate) async fn prepare_batch_covers_until(
    cache: &Arc<Cache>,
    songs: &mut [crate::model::SongCardDto],
    deadline: Option<tokio::time::Instant>,
) -> bool {
    let mut urls = songs
        .iter()
        .filter(|song| song.cover_data_uri.is_none() && song.cover_error.is_none())
        .map(|s| s.album_pic_url.clone())
        .filter(|url| !url.is_empty())
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .peekable();
    let mut tasks = tokio::task::JoinSet::new();
    let mut results = std::collections::HashMap::new();
    let mut complete = true;
    loop {
        while tasks.len() < 4
            && deadline.is_none_or(|deadline| tokio::time::Instant::now() < deadline)
        {
            let Some(url) = urls.next() else {
                break;
            };
            let cache = cache.clone();
            tasks.spawn(async move {
                let result = prepare_song_cover(&cache, &url).await;
                (url, result)
            });
        }
        if tasks.is_empty() {
            complete = urls.peek().is_none();
            break;
        }
        let result = match deadline {
            Some(deadline) => match tokio::time::timeout_at(deadline, tasks.join_next()).await {
                Ok(result) => result,
                Err(_) => {
                    complete = false;
                    break;
                }
            },
            None => tasks.join_next().await,
        };
        match result {
            Some(Ok((url, result))) => {
                results.insert(url, result);
            }
            Some(Err(_)) => {}
            None => break,
        }
    }
    for song in songs {
        if song.cover_data_uri.is_some() || song.cover_error.is_some() {
            continue;
        }
        song.cover_error = None;
        match results.get(&song.album_pic_url) {
            Some(Ok(data)) => song.cover_data_uri = data.clone(),
            Some(Err(error)) => song.cover_error = Some(error.clone()),
            _ => {}
        }
    }
    complete
}
