//! Skills run from the ordinary hand dock and share its generation.
use super::{
    auto_hand::AutoHandService, discovery_preview, discovery_window, hand, hand_actions, hand_dock,
};
use crate::{
    core::cache::Cache,
    settings::music_setting::{MusicSetting, MusicSettingDesktop},
};
use std::sync::Arc;
use tauri::{Emitter, Manager};

fn current(app: &tauri::AppHandle) -> Result<MusicSetting, String> {
    app.state::<AutoHandService>().ensure_manual()?;
    let settings = MusicSetting::load(app).map_err(|e| e.to_string())?;
    if !settings.hand.enabled
        || !hand::visible(app)
        || hand::preview(app)
        || discovery_preview::isolated(app)
    {
        return Err("错误：手牌模式未开启".into());
    }
    Ok(settings)
}

#[tauri::command]
pub fn scrawl_remaining(app: tauri::AppHandle, platform: String) -> Result<usize, String> {
    let settings = current(&app)?;
    if !settings.hand.scrawl || settings.active_platform() != Some(&platform) {
        return Err("错误：手牌已改变".into());
    }
    let count = hand_actions::store(&app)?
        .load_platform(Some(&platform))?
        .cards
        .len();
    Ok((settings.hand.capacity as usize).saturating_sub(count))
}

fn overlay_visible(app: &tauri::AppHandle) -> bool {
    app.get_webview_window("overlay")
        .is_some_and(|w| w.is_visible().unwrap_or(false))
}

#[tauri::command]
pub async fn use_hand_skill(
    app: tauri::AppHandle,
    skill: String,
    generation: u64,
    cache: tauri::State<'_, Arc<Cache>>,
) -> Result<(), String> {
    let operation = cache.operation.lock().await;
    let settings = current(&app)?;
    let platform = settings.active_platform().ok_or("请先启用一个歌单")?;
    if overlay_visible(&app) || !hand_dock::current_generation(&app, generation) {
        return Err("错误：手牌已改变".into());
    }
    if skill == "scrawl" {
        if scrawl_remaining(app.clone(), platform.into())? == 0 {
            return Err("错误：手牌已满".into());
        }
        drop(operation);
        return discovery_window::open_with(&app, Some(platform.into())).await;
    }
    if skill != "stoke" || !settings.hand.stoke {
        return Err("错误：无法使用添柴".into());
    }
    let ids: Vec<_> = hand_actions::store(&app)?
        .load_platform(Some(platform))?
        .cards
        .into_iter()
        .map(|c| c.id)
        .collect();
    let service = hand_actions::service(&app)?;
    drop(operation);
    let songs = service.prepare_stoke(&settings, ids.len() as u32).await?;
    let _operation = cache.operation.lock().await;
    if current(&app)? != settings
        || overlay_visible(&app)
        || !hand_dock::current_generation(&app, generation)
    {
        return Err("错误：手牌已改变".into());
    }
    service.commit_stoke(&settings, &ids, songs).await?;
    let _ = app.emit("discovery-history-changed", ());
    hand_actions::changed(&app, cache.inner()).await
}
