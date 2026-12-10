use super::{
    auto_hand::AutoHandService,
    library,
    media_session::{MediaSessionService, Snapshot},
};
use crate::services::platform_account;
use discoas_core::{
    auto_hand::{normalize, track_title},
    core::playlist::SourceKind,
    model::{PlaySongArgs, PlaybackMetadata, SongCardDto},
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};

#[derive(Clone)]
struct Track {
    args: PlaySongArgs,
    title: String,
    artists: Vec<String>,
    metadata: PlaybackMetadata,
}

struct Dispatch {
    track: Track,
    token: u64,
    after_revision: u64,
    started: Instant,
    dispatched: bool,
    bound: Option<(String, u64)>,
}

#[derive(Default)]
pub struct PlaybackLikes {
    playback: Mutex<Option<Dispatch>>,
    favorites: Mutex<HashMap<(String, String), (Instant, HashSet<String>)>>,
}

impl PlaybackLikes {
    pub(super) fn begin(
        &self,
        args: &PlaySongArgs,
        card: Option<&SongCardDto>,
        media: &Snapshot,
        token: u64,
    ) {
        let capability =
            platform_account::adapter(&args.platform).is_some_and(|provider| provider.likes);
        *self.playback.lock().unwrap() = card
            .filter(|card| capability && !card.title.is_empty())
            .map(|card| Dispatch {
                track: Track {
                    args: args.clone(),
                    title: card.title.clone(),
                    artists: card.artist_names.clone(),
                    metadata: card.playback_metadata.clone(),
                },
                token,
                after_revision: media.track_revision,
                started: Instant::now(),
                dispatched: false,
                bound: None,
            });
    }

    pub(super) fn finish(&self, token: u64, success: bool, media: &Snapshot) {
        let mut playback = self.playback.lock().unwrap();
        if let Some(pending) = playback.as_mut().filter(|pending| pending.token == token) {
            if success {
                pending.dispatched = true;
            } else {
                *playback = None;
            }
        }
        drop(playback);
        self.observe(media);
    }

    pub(super) fn observe(&self, media: &Snapshot) {
        let mut playback = self.playback.lock().unwrap();
        let Some(pending) = playback.as_mut() else {
            return;
        };
        if let Some((session, revision)) = &pending.bound {
            if *revision != media.track_revision || session != &media.session_id {
                *playback = None;
            }
            return;
        }
        if pending.started.elapsed()
            > Duration::from_millis(discoas_core::auto_hand::CONFIRM_TIMEOUT_MS)
        {
            *playback = None;
            return;
        }
        let metadata = &pending.track.metadata;
        let title = if metadata.title.is_empty() {
            &pending.track.title
        } else {
            &metadata.title
        };
        if pending.dispatched
            && media.track_revision > pending.after_revision
            && !media.session_id.is_empty()
            && media.platform.as_deref() == Some(&pending.track.args.platform)
            && !media.title.is_empty()
            && track_title(&media.title) == track_title(title)
            && (metadata.album.is_empty()
                || media.album.is_empty()
                || normalize(&metadata.album) == normalize(&media.album))
            && (metadata.track_number == 0
                || media.track_number == 0
                || metadata.track_number == media.track_number)
            && pending.track.artists.first().is_some_and(|artist| {
                let artist = normalize(artist);
                !artist.is_empty()
                    && (normalize(&media.artist) == artist
                        || media
                            .artist
                            .split(['/', '、', ',', '，', ';', '；'])
                            .any(|name| normalize(name) == artist))
            })
        {
            pending.bound = Some((media.session_id.clone(), media.track_revision));
        }
    }

    fn current(&self, media: &Snapshot) -> Option<Track> {
        self.playback
            .lock()
            .unwrap()
            .as_ref()
            .filter(|pending| {
                pending.bound.as_ref().is_some_and(|(session, revision)| {
                    session == &media.session_id && *revision == media.track_revision
                })
            })
            .map(|pending| pending.track.clone())
    }

    fn known_like(&self, key: &(String, String), song_id: &str) -> Option<bool> {
        self.favorites
            .lock()
            .unwrap()
            .get(key)
            .filter(|(read_at, _)| read_at.elapsed() < Duration::from_secs(60))
            .map(|(_, ids)| ids.contains(song_id))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LikeStatus {
    supported: bool,
    signed_in: bool,
    can_like: bool,
    liked: Option<bool>,
    track_revision: u64,
}

fn active_provider(app: &tauri::AppHandle, media: &Snapshot) -> Option<platform_account::Adapter> {
    let settings = library::repository(app).ok()?.load_settings().ok()?;
    let platform = media
        .platform
        .as_deref()
        .or_else(|| settings.active_platform())?;
    platform_account::adapter(platform).filter(|provider| provider.likes)
}

#[tauri::command]
pub async fn playback_like_status(app: tauri::AppHandle) -> Result<LikeStatus, String> {
    let likes = app.state::<PlaybackLikes>();
    let media = app.state::<MediaSessionService>().snapshot();
    let provider = active_provider(&app, &media);
    let mut status = LikeStatus {
        supported: provider.is_some(),
        signed_in: false,
        can_like: false,
        liked: None,
        track_revision: media.track_revision,
    };
    let Some(provider) = provider else {
        return Ok(status);
    };
    if app.state::<AutoHandService>().state().busy {
        return Ok(status);
    }
    let account_service = app.state::<super::platform_account::AccountService>();
    let _guard = account_service.0.lock().await;
    let repository = library::repository(&app)?;
    let Some(account) = platform_account::saved_account(repository.root(), provider.platform)
    else {
        return Ok(status);
    };
    let Some(cli) = provider.cli() else {
        return Ok(status);
    };
    if cli.require_account(&account).await.is_err() {
        return Ok(status);
    }
    status.signed_in = true;
    let Some(track) = likes.current(&media) else {
        return Ok(status);
    };
    status.can_like = true;
    let key = (provider.platform.to_owned(), account);
    if let Some(liked) = likes.known_like(&key, &track.args.song_id) {
        status.liked = Some(liked);
    } else if let Ok(ids) = cli.favorites().await {
        status.liked = Some(ids.contains(&track.args.song_id));
        likes
            .favorites
            .lock()
            .unwrap()
            .insert(key, (Instant::now(), ids));
    }
    Ok(status)
}

fn current_track(app: &tauri::AppHandle, track_revision: u64) -> Result<Track, String> {
    let media = app.state::<MediaSessionService>().snapshot();
    if media.track_revision != track_revision || app.state::<AutoHandService>().state().busy {
        return Err("当前播放已变化".into());
    }
    app.state::<PlaybackLikes>()
        .current(&media)
        .ok_or_else(|| "无法确认当前曲目".into())
}

#[tauri::command]
pub async fn set_playback_like(
    app: tauri::AppHandle,
    track_revision: u64,
    liked: bool,
) -> Result<(), String> {
    let account_service = app.state::<super::platform_account::AccountService>();
    let _guard = account_service.0.lock().await;
    let track = current_track(&app, track_revision)?;
    let provider = platform_account::adapter(&track.args.platform)
        .filter(|provider| provider.likes)
        .ok_or("此平台暂不支持喜欢歌曲")?;
    let repository = library::repository(&app)?;
    let account = platform_account::saved_account(repository.root(), provider.platform)
        .ok_or("请先登录此平台")?;
    let cli = provider.cli().ok_or("请安装平台 CLI")?;
    let cached = SourceKind::parse(&track.args.source_kind)
        .ok()
        .and_then(|kind| {
            repository
                .load_source(provider.platform, &track.args.source_id, kind)
                .ok()
        })
        .and_then(|data| {
            data["tracks_info"].as_array()?.iter().find_map(|item| {
                (item["id"].as_str() == Some(&track.args.song_id))
                    .then(|| platform_account::encrypted_id(item))
                    .flatten()
                    .map(str::to_owned)
            })
        });
    cli.require_account(&account).await?;
    let encrypted = match cached {
        Some(value) => value,
        None => {
            cli.resolve_song(&track.args.song_id, &track.title, &track.artists.join(" "))
                .await?
        }
    };
    super::media_session::read_media_session(&app, false).await?;
    if current_track(&app, track_revision)?.args.song_id != track.args.song_id {
        return Err("当前播放已变化".into());
    }
    cli.set_like(&encrypted, liked).await?;
    let likes = app.state::<PlaybackLikes>();
    let key = (provider.platform.to_owned(), account);
    if let Some((_, ids)) = likes.favorites.lock().unwrap().get_mut(&key) {
        if liked {
            ids.insert(track.args.song_id);
        } else {
            ids.remove(&track.args.song_id);
        }
    }
    let _ = app.emit("playback-like-changed", ());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_confirmed_dispatch_can_bind_an_id_and_the_next_track_revokes_it() {
        let likes = PlaybackLikes::default();
        let args = PlaySongArgs {
            platform: "NeteaseCloudMusic".into(),
            song_id: "202".into(),
            source_id: "99".into(),
            source_kind: "playlist".into(),
            filename: String::new(),
        };
        let card = SongCardDto {
            title: "Same Title".into(),
            artist_names: vec!["Artist".into()],
            ..Default::default()
        };
        let mut media = Snapshot {
            platform: Some(args.platform.clone()),
            session_id: "native".into(),
            track_revision: 1,
            title: card.title.clone(),
            artist: card.artist_names[0].clone(),
            ..Default::default()
        };
        assert!(likes.current(&media).is_none());
        likes.begin(&args, Some(&card), &media, 5);
        likes.finish(5, true, &media);
        assert!(likes.current(&media).is_none());
        media.track_revision += 1;
        media.artist = "Other".into();
        likes.observe(&media);
        assert!(likes.current(&media).is_none());
        media.track_revision += 1;
        media.artist = "Artist".into();
        likes.observe(&media);
        assert_eq!(likes.current(&media).unwrap().args.song_id, "202");
        media.playing = true;
        likes.observe(&media);
        assert!(likes.current(&media).is_some());
        media.track_revision += 1;
        likes.observe(&media);
        assert!(likes.current(&media).is_none());
    }
}
