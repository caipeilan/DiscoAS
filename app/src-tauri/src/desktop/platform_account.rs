use super::library;
use crate::services::platform_account::{self, Adapter, Profile, Recommendation, ADAPTERS};
use discoas_core::{
    core::cache::Cache,
    settings::music_setting::{SourceConfig, SourceIdentity},
};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{Emitter, Manager};

#[derive(Default)]
pub struct AccountService(
    pub(super) tokio::sync::Mutex<()>,
    Mutex<HashMap<String, tauri::async_runtime::JoinHandle<()>>>,
);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendationView {
    #[serde(flatten)]
    source: SourceIdentity,
    recommendation: Recommendation,
    current_account: bool,
    owner_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    platform: &'static str,
    status: &'static str,
    name: Option<String>,
    recommendations: &'static [Recommendation],
    sources: Vec<RecommendationView>,
    setup_url: &'static str,
}

fn provider(platform: &str) -> Result<Adapter, String> {
    platform_account::adapter(platform).ok_or_else(|| "此平台暂未接入登录".into())
}

async fn sync_profile(
    app: &tauri::AppHandle,
    provider: Adapter,
    profile: Option<&Profile>,
) -> Result<(), String> {
    let repository = library::repository(app)?;
    let cache = app.state::<Arc<Cache>>();
    let _guard = cache.operation.lock().await;
    let previous = platform_account::known_profile(repository.root(), provider.platform);
    if previous.as_ref() != profile {
        platform_account::remember_profile(repository.root(), provider, profile)?;
    }
    let mut settings = repository.load_settings()?;
    let mut disabled = false;
    for source in &mut settings.sources {
        let identity = SourceIdentity::from(&*source);
        if source.platform == provider.platform
            && source.enabled
            && platform_account::managed_recommendation(&identity)
                .is_some_and(|(_, owner)| profile.is_none_or(|value| value.id != owner))
        {
            source.enabled = false;
            disabled = true;
        }
    }
    if disabled {
        repository.save_settings(&settings)?;
        library::changed(app, cache.inner()).await;
    }
    if previous.as_ref() != profile {
        let _ = app.emit("account-changed", provider.platform);
    }
    Ok(())
}

async fn account_view(app: &tauri::AppHandle, provider: Adapter) -> Result<AccountView, String> {
    let (status, profile) = match provider.cli() {
        None => ("cli_missing", None),
        Some(cli) => match cli.profile().await {
            Ok(profile) => {
                sync_profile(app, provider, profile.as_ref()).await?;
                (
                    if profile.is_some() {
                        "connected"
                    } else {
                        "signed_out"
                    },
                    profile,
                )
            }
            Err(error) if error == platform_account::SETUP_REQUIRED => ("setup", None),
            Err(_) => ("unavailable", None),
        },
    };
    let repository = library::repository(app)?;
    let playlists = repository
        .load_settings()?
        .sources
        .iter()
        .filter(|source| source.platform == provider.platform)
        .filter_map(|source| {
            let identity = SourceIdentity::from(source);
            let (kind, owner) = platform_account::managed_recommendation(&identity)?;
            let current_account = profile.as_ref().is_some_and(|profile| profile.id == owner);
            let owner_id = owner.to_owned();
            Some(RecommendationView {
                source: identity,
                recommendation: kind,
                current_account,
                owner_id,
            })
        })
        .collect();
    Ok(AccountView {
        platform: provider.platform,
        status,
        name: profile.map(|profile| profile.name),
        recommendations: provider.recommendations,
        sources: playlists,
        setup_url: provider.setup_url,
    })
}

#[tauri::command]
pub async fn account_list(app: tauri::AppHandle) -> Result<Vec<AccountView>, String> {
    let service = app.state::<AccountService>();
    let _guard = service.0.lock().await;
    let mut accounts = Vec::new();
    for &provider in ADAPTERS {
        accounts.push(account_view(&app, provider).await?);
    }
    Ok(accounts)
}

#[tauri::command]
pub async fn begin_account_login(app: tauri::AppHandle, platform: String) -> Result<(), String> {
    let service = app.state::<AccountService>();
    let _guard = service.0.lock().await;
    let cli = provider(&platform)?.cli().ok_or("请安装网易云 CLI")?;
    match cli.profile().await {
        Ok(Some(_)) => return Ok(()),
        Err(error) if error == platform_account::SETUP_REQUIRED => return Err(error),
        _ => {}
    }
    let mut sessions = service.1.lock().unwrap();
    if let Some(previous) = sessions.remove(&platform) {
        previous.abort();
    }
    let mut child = cli.authorize()?;
    let handle = tauri::async_runtime::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(120), child.wait()).await;
    });
    sessions.insert(platform, handle);
    Ok(())
}

#[tauri::command]
pub async fn logout_account(app: tauri::AppHandle, platform: String) -> Result<(), String> {
    let service = app.state::<AccountService>();
    let _guard = service.0.lock().await;
    let provider = provider(&platform)?;
    let cli = provider.cli().ok_or("请安装网易云 CLI")?;
    cli.logout().await?;
    if cli.profile().await?.is_some() {
        return Err("网易云 CLI 尚未退出登录".into());
    }
    if let Some(previous) = service.1.lock().unwrap().remove(&platform) {
        previous.abort();
    }
    sync_profile(&app, provider, None).await
}

#[tauri::command]
pub async fn add_account_playlist(
    app: tauri::AppHandle,
    platform: String,
    recommendation: Recommendation,
) -> Result<library::LibraryPatch, String> {
    let service = app.state::<AccountService>();
    let _guard = service.0.lock().await;
    let provider = provider(&platform)?;
    if !provider.recommendations.contains(&recommendation) {
        return Err("此平台不支持该推荐歌单".into());
    }
    let cli = provider.cli().ok_or("请安装网易云 CLI")?;
    let profile = cli.profile().await?.ok_or("请先登录此平台")?;
    sync_profile(&app, provider, Some(&profile)).await?;
    let source = recommendation.identity(&platform, &profile.id);
    let cache = app.state::<Arc<Cache>>();
    library::refresh_source_job(
        &app,
        cache.inner(),
        SourceConfig {
            platform,
            source_id: source.source_id,
            source_kind: source.source_kind,
            title: recommendation.name().into(),
            remark: String::new(),
            updated_at: String::new(),
            enabled: false,
        },
        None,
        false,
        None,
    )
    .await
}

#[tauri::command]
pub async fn remove_account_playlist(
    app: tauri::AppHandle,
    source: SourceIdentity,
) -> Result<library::LibraryPatch, String> {
    let cache = app.state::<Arc<Cache>>();
    let _guard = cache.operation.lock().await;
    let repository = library::repository(&app)?;
    let was_enabled = repository
        .load_settings()?
        .enabled_sources()
        .any(|entry| source.matches(entry));
    repository.remove_recommendation(&source)?;
    app.state::<crate::services::library_jobs::LibraryJobs>()
        .invalidate_source(&library::source_key(
            &source.platform,
            &source.source_kind,
            &source.source_id,
        ));
    library::changed_with_invalidation(&app, cache.inner(), was_enabled).await;
    library::library_patch(&app, &repository, None)
}
