//! Desktop path adapter for the reusable image cache.
use crate::core::cache::Cache;
pub use discoas_core::image_cache::library_key;
use std::sync::Arc;

#[cfg(windows)]
mod thumbnail;
#[cfg(windows)]
pub(crate) use thumbnail::history_thumbnail;

fn cover_root(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    crate::paths::cover_pic_dir(app)
        .map(|path| path.join("library"))
        .map_err(|error| error.to_string())
}

pub fn read_library_cover(app: &tauri::AppHandle, key: &str) -> Option<String> {
    discoas_core::image_cache::read_library_cover(&cover_root(app).ok()?, key)
}

pub fn library_cover_revision(app: &tauri::AppHandle, key: &str) -> Option<String> {
    discoas_core::image_cache::library_cover_revision(&cover_root(app).ok()?, key)
}

pub async fn read_cached_image(
    _app: &tauri::AppHandle,
    cache: &Arc<Cache>,
    url: &str,
) -> Option<String> {
    discoas_core::image_cache::read_cached_image(cache, url)
        .await
        .map(|data| data.to_string())
}
