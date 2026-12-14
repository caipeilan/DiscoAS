//! Offline tests through the actual NetEase and QQ request builders and response parsers.
use super::*;
use crate::{
    core::discover::{load_one_batch_cached, load_one_card_cached},
    image_cache::disk::CoverDiskCache,
    platforms::{names, TEST_MUSIC_SERVER},
};
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};

async fn with_server(test: impl AsyncFnOnce(&TcpListener)) {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let run = TEST_MUSIC_SERVER.scope(server.local_addr().unwrap(), test(&server));
    timeout(Duration::from_secs(15), run)
        .await
        .expect("missing request or stuck discovery");
}

// Leave the response pending so a test can cancel precisely after the request arrives.
async fn request(server: &TcpListener, platform: &str, expected: &[u64]) -> TcpStream {
    let (stream, ids) = read_request(server, platform).await;
    assert_eq!(ids, json!(expected));
    stream
}

async fn read_request(server: &TcpListener, platform: &str) -> (TcpStream, Value) {
    let (stream, _) = server.accept().await.unwrap();
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    reader.read_line(&mut first).await.unwrap();
    let mut length = 0;
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = n.trim().parse().unwrap();
        }
    }
    let ids = if platform == names::NETEASE {
        assert!(first.starts_with("GET /api/song/detail/?"));
        let url = reqwest::Url::parse(&format!(
            "http://localhost{}",
            first.split_whitespace().nth(1).unwrap()
        ))
        .unwrap();
        let (_, ids) = url.query_pairs().find(|(key, _)| key == "ids").unwrap();
        serde_json::from_str::<Value>(&ids).unwrap()
    } else {
        assert!(first.starts_with("POST /cgi-bin/musicu.fcg "));
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await.unwrap();
        let data: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(data["req"]["method"], "CgiGetTrackInfo");
        data["req"]["param"]["ids"].clone()
    };
    (reader.into_inner(), ids)
}

async fn respond(mut stream: TcpStream, status: &str, data: Value) {
    let body = data.to_string();
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await.unwrap();
}

const COVER: &[u8] = b"\x89PNG\r\n\x1a\nfixture";

async fn success(server: &TcpListener, fixture: &Fixture, platform: &str, id: u64) {
    let stream = request(server, platform, &[id]).await;
    let track = json!({"id":id, "name":format!("{platform}-{id}"),
        "album":{"picUrl":fixture.0.join("cover.png")}});

    let data = if platform == names::NETEASE {
        json!({"code":200, "songs":[track]})
    } else {
        json!({"code":0, "req":{"code":0, "data":{"tracks":[track]}}})
    };
    respond(stream, "200 OK", data).await;
}

async fn offline<T>(server: &TcpListener, work: impl Future<Output = T>) -> T {
    tokio::select! {
        biased;
        _ = server.accept() => panic!("unexpected extra detail request"),
        result = work => result,
    }
}

async fn reopen(fixture: &Fixture) -> Arc<Cache> {
    let cache = Cache::new();
    let disk = CoverDiskCache::open(&fixture.0.join("cache"), 1024 * 1024).unwrap();
    cache.configure_images(Some(Arc::new(disk)), 0).await;
    cache
}

#[tokio::test]
async fn actual_loaders_reuse_only_current_ids_and_keep_platforms_separate() {
    with_server(async |server| {
        let fixture = Fixture::new();
        fixture.settings(true);
        let mut settings = fixture.service(Cache::new()).settings().unwrap();
        settings.mystery_songs_enabled = false;
        settings.normal_song_count = 2;
        for platform in [names::NETEASE, names::QQ] {
            let source = SourceConfig {
                platform: platform.into(),
                ..settings.sources[0].clone()
            };
            let cache = reopen(&fixture).await;
            let old = json!({"song_ids":["1"],"tracks_info":[{"id":"1","name":"Stale"}]});
            let excluded = HashSet::new();
            let (first, _) = tokio::join!(
                load_one_batch_cached(&old, &source, &settings, &cache, &excluded),
                success(server, &fixture, platform, 1)
            );
            let mut song = first.unwrap().pop().unwrap();
            assert_eq!(song.title, format!("{platform}-1"));
            drop(cache);

            let cache = reopen(&fixture).await;
            let source = SourceConfig {
                source_id: "updated".into(),
                ..source
            };
            let updated = json!({"song_ids":["1","2"]});
            let (both, _) = tokio::join!(
                load_one_batch_cached(&updated, &source, &settings, &cache, &excluded),
                success(server, &fixture, platform, 2)
            );
            let both = both.unwrap();
            assert_eq!(both.len(), 2);
            assert!(both
                .iter()
                .all(|s| s.title == format!("{platform}-{}", s.song_id)));
            drop(cache);

            let cache = reopen(&fixture).await;
            let only_two = json!({"song_ids":["2"]});
            let current = offline(
                server,
                load_one_batch_cached(&only_two, &source, &settings, &cache, &excluded),
            )
            .await
            .unwrap();
            assert_eq!(current.len(), 1);
            assert_eq!(current[0].song_id, "2");
            assert_eq!(current[0].title, format!("{platform}-2"));
            song.source_id = source.source_id.clone();
            let single = offline(
                server,
                load_one_card_cached(&updated, &settings, &cache, song),
            )
            .await
            .unwrap();
            assert_eq!(single.title, format!("{platform}-1"));
            assert!(single.details_ready());
        }
        let cache = reopen(&fixture).await;
        let disk = cache.image_disk().unwrap();
        assert!(disk.bytes() > 0);
        cache.clear_caches().await.unwrap();
        assert_eq!(disk.bytes(), 0);
    })
    .await;
}

fn netease() -> Fixture {
    let fixture = Fixture::new();
    fixture.settings(true);
    std::fs::write(fixture.0.join("cover.png"), COVER).unwrap();
    fixture.configure(|s| {
        s.sources[0].platform = names::NETEASE.into();
        s.sources[0].source_id = "123".into();
        s.mystery_songs_enabled = false;
        s.hand_discovery.enabled = true;
        s.preload_batch_count = 1;
    });
    LibraryStore::new(fixture.0.clone())
        .save_playlist_json(
            names::NETEASE,
            "123",
            SourceKind::Playlist,
            &json!({"song_ids":["1"]}),
        )
        .unwrap();
    fixture
}

#[tokio::test]
async fn invalid_disk_details_are_replaced_once_then_reused_after_restart() {
    with_server(async |server| {
        let fixture = netease();
        let fetch = async || {
            let service = fixture.service(reopen(&fixture).await);
            let (batch, _) = tokio::join!(
                service.discover(false),
                success(server, &fixture, names::NETEASE, 1)
            );
            assert_eq!(batch.unwrap().songs[0].title, "NeteaseCloudMusic-1");
        };
        fetch().await;
        let path = std::fs::read_dir(fixture.0.join("cache/covers-v1"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|p| p.extension().is_some_and(|ext| ext == "song-detail"))
            .unwrap();
        let original: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let now = std::time::SystemTime::now();
        let mut aged = original.clone();
        aged["saved"] = json!(now - Duration::from_secs(29 * 86400));
        std::fs::write(&path, aged.to_string()).unwrap();
        let service = fixture.service(reopen(&fixture).await);
        let cached = offline(server, service.discover(false)).await.unwrap();
        assert_eq!(cached.songs[0].title, "NeteaseCloudMusic-1");
        drop(service);
        aged["saved"] = json!(now - Duration::from_secs(30 * 86400));
        let mut blank = original.clone();
        blank["detail"]["name"] = json!("  ");
        let mut mismatch = original;
        mismatch["key"] = json!("another platform");
        for invalid in [
            String::new(),
            "{".into(),
            aged.to_string(),
            blank.to_string(),
            mismatch.to_string(),
        ] {
            std::fs::write(&path, invalid).unwrap();
            fetch().await;
            let service = fixture.service(reopen(&fixture).await);
            let batch = offline(server, service.discover(false)).await.unwrap();
            assert_eq!(batch.songs[0].title, "NeteaseCloudMusic-1");
        }
    })
    .await;
}

#[tokio::test]
async fn clearing_during_a_request_prevents_a_late_cache_write() {
    with_server(async |server| {
        let fixture = netease();
        let cache = reopen(&fixture).await;
        let service = fixture.service(cache.clone());
        let (batch, _) = tokio::join!(service.discover(false), async {
            let socket = request(server, names::NETEASE, &[1]).await;
            cache.clear_caches().await.unwrap();
            respond(
                socket,
                "200 OK",
                json!({"code":200,"songs":[{"id":1,"name":"Before clear",
                    "album":{"picUrl":fixture.0.join("cover.png")}}]}),
            )
            .await;
        });
        assert_eq!(batch.unwrap().songs[0].title, "Before clear");
        // Cover preparation starts after clear, so only the new cover may be stored.
        assert_eq!(cache.image_disk().unwrap().bytes(), COVER.len() as u64);
        let (fresh, _) = tokio::join!(
            service.discover(true),
            success(server, &fixture, names::NETEASE, 1)
        );
        assert_eq!(fresh.unwrap().songs[0].title, "NeteaseCloudMusic-1");
    })
    .await;
}

#[tokio::test]
async fn repeated_cancellation_drops_inflight_requests_then_allows_recovery() {
    with_server(async |server| {
        let fixture = netease();
        let cache = reopen(&fixture).await;
        let service = fixture.service(cache.clone());
        for _ in 0..50 {
            let cancel = async {
                let pending = request(server, names::NETEASE, &[1]).await;
                service.cancel().await.unwrap();
                pending
            };
            let (result, _pending) = tokio::join!(service.discover(false), cancel);
            assert!(matches!(result, Err(error) if error == DISCOVERY_CANCELLED));
        }
        // A foreground draw waiting for the same ID must stop with the preload.
        let (preload, _pending) = tokio::join!(service.preload(), async {
            let pending = request(server, names::NETEASE, &[1]).await;
            let (draw, cancelled) = tokio::join!(biased; service.discover(false), service.cancel());
            cancelled.unwrap();
            assert!(matches!(draw, Err(error) if error == DISCOVERY_CANCELLED));
            pending
        });
        preload.unwrap();
        assert!(!cache.is_preloading());
        assert_eq!(cache.batch_count().await, 0);
        assert!(cache.current_batch.lock().await.is_none());
        assert!(service.history().unwrap().is_empty());
        // Let the 250 ms retry interval elapse before a new discovery.
        offline(server, tokio::time::sleep(Duration::from_millis(350))).await;
        let (recovered, _) = tokio::join!(
            service.discover(false),
            success(server, &fixture, names::NETEASE, 1)
        );
        assert_eq!(recovered.unwrap().songs[0].title, "NeteaseCloudMusic-1");
        service.cancel().await.unwrap();
        offline(server, service.preload()).await.unwrap();
        assert_eq!(cache.batch_count().await, 1);
    })
    .await;
}

#[tokio::test]
async fn http_and_business_405_and_429_stop_retries_across_queues() {
    with_server(async |server| {
        for (status, body, code) in [
            ("405 Method Not Allowed", json!({}), "http_405"),
            ("200 OK", json!({"code":405}), "business_405"),
            ("429 Too Many Requests", json!({}), "http_429"),
            ("200 OK", json!({"code":429}), "business_429"),
        ] {
            let fixture = netease();
            let cache = Cache::new();
            let (tx, log) = std::sync::mpsc::channel();
            let service =
                fixture
                    .service(cache.clone())
                    .with_detail_log(move |stage, _, reason| {
                        tx.send((stage.to_owned(), reason.to_owned())).unwrap();
                    });
            let (result, _) = tokio::join!(service.discover(false), async {
                respond(request(server, names::NETEASE, &[1]).await, status, body).await;
            });
            assert!(result.is_err());
            assert_eq!(log.try_recv().unwrap(), ("discover".into(), code.into()));
            assert!(service.history().unwrap().is_empty());
            let mini = DiscoveryService::for_hand(&fixture.0, Cache::independent(&cache));
            assert!(offline(server, mini.discover(false)).await.is_err());
            assert!(offline(server, service.preload()).await.is_err());
            assert_eq!(
                log.try_recv().unwrap(),
                ("preload".into(), "detail_cooldown".into())
            );
        }
    })
    .await;
}

#[tokio::test]
async fn refused_draw_preserves_ready_cards_and_fills_mystery_from_disk_only() {
    with_server(async |server| {
        let fixture = netease();
        let service = fixture.service(reopen(&fixture).await);
        let (warm, _) = tokio::join!(
            service.discover(false),
            success(server, &fixture, names::NETEASE, 1)
        );
        let ready = warm.unwrap().songs.remove(0);
        drop(service);
        LibraryStore::new(fixture.0.clone())
            .save_playlist_json(
                names::NETEASE,
                "123",
                SourceKind::Playlist,
                &json!({"song_ids":["1","2","3"]}),
            )
            .unwrap();
        let cache = reopen(&fixture).await;
        let service = fixture.service(cache.clone());
        let setting = service.settings().unwrap();
        let inputs = service.sampling_inputs(&setting).unwrap();
        let mut existing = ready.clone();
        existing.song_id = "2".into();
        let missing = SongCardDto {
            platform: names::NETEASE.into(),
            song_id: "3".into(),
            mystery_mode: true,
            ..Default::default()
        };
        let prepare = |excluded| {
            service.prepare_parts(
                &setting,
                BATCH_PREPARATION_TIMEOUT,
                &inputs.snapshot,
                excluded,
                &inputs.weights,
                Some(vec![existing.clone(), missing.clone()]),
                "discover",
            )
        };
        let (batch, _) = tokio::join!(prepare(&inputs.excluded), async {
            respond(
                request(server, names::NETEASE, &[3]).await,
                "200 OK",
                json!({"code":405}),
            )
            .await;
        });
        let batch = batch.unwrap();
        assert_eq!(batch.songs.len(), 2);
        assert_eq!(batch.songs[0].song_id, "2");
        assert_eq!(batch.songs[1].song_id, "1");
        assert_eq!(batch.songs[1].title, "???");
        assert!(batch.songs.iter().all(SongCardDto::details_ready));
        let excluded = HashSet::from(["1".to_string()]);
        let partial = offline(server, prepare(&excluded)).await.unwrap();
        assert_eq!(partial.songs.len(), 1);
        assert_eq!(partial.songs[0].song_id, "2");
        assert!(service.history().unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn ranked_discovery_requests_one_new_batch_per_display() {
    with_server(async |server| {
        let fixture = netease();
        fixture.configure(|s| {
            s.weighting_mode = DiscoveryWeightingMode::Ranked;
            s.preload_batch_count = 10;
            s.normal_song_count = 3;
            s.mystery_songs_enabled = true;
            s.mystery_song_count = 1;
            s.deduplicate_preloaded_batches = true;
            s.recent_exclusion_mode = HistoryExclusion::Discovered;
            s.recent_exclusion_limit = 20;
        });
        let ids: Vec<_> = (1..=100).map(|n| n.to_string()).collect();
        LibraryStore::new(fixture.0.clone())
            .save_playlist_json(
                names::NETEASE,
                "123",
                SourceKind::Playlist,
                &json!({"song_ids":ids}),
            )
            .unwrap();
        let cache = Cache::new();
        let service = fixture.service(cache.clone());
        static LAST_PRELOAD: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
        cache.set_discovery_trace(|stage, detail| {
            if stage == "preloaded" {
                *LAST_PRELOAD.lock().unwrap() = detail.to_owned();
            }
        });
        let mut requests = 0;
        let mut tracks = HashSet::new();
        let serve = async {
            loop {
                let (stream, ids) = read_request(server, names::NETEASE).await;
                requests += 1;
                assert!(requests <= 15);
                let ids = ids.as_array().unwrap();
                assert_eq!(ids.len(), 4);
                let songs = ids
                    .iter()
                    .map(|id| {
                        assert!(tracks.insert(id.as_u64().unwrap()));
                        json!({"id":id, "name":format!("song-{id}"),
                        "album":{"picUrl":fixture.0.join("cover.png")}})
                    })
                    .collect::<Vec<_>>();
                respond(stream, "200 OK", json!({"code":200, "songs":songs})).await;
            }
        };
        let run = async {
            service.preload().await.unwrap();
            for _ in 0..5 {
                let batch = service.discover(false).await.unwrap();
                assert_eq!(batch.songs.len(), 4);
                assert!(batch.songs[3].mystery_mode);
                assert!(service
                    .record_discovery_displayed(&identities(&batch.songs))
                    .await
                    .unwrap());
                service.cancel().await.unwrap();
                assert_eq!(cache.batch_count().await, 9);
                service.preload().await.unwrap();
                assert_eq!(cache.batch_count().await, 10);
            }
        };
        tokio::select! {
            _ = serve => unreachable!(),
            _ = run => {}
        }
        assert_eq!(requests, 15);
        assert_eq!(tracks.len(), 60);
        let log = LAST_PRELOAD.lock().unwrap().clone();
        assert!(log.contains("scope=main queued=10 "));
        assert!(log.contains("foreground=0 background=15"));
        assert_eq!(service.history().unwrap().len(), 20);
    })
    .await;
}
