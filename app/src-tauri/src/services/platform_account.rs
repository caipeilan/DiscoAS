use discoas_core::{
    platforms::{names, storage::atomic_write},
    settings::music_setting::SourceIdentity,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    env,
    path::{Path, PathBuf},
    process::Output,
    time::Duration,
};

pub const SETUP_URL: &str = "https://music.163.com/st/ncmcli";
pub const SETUP_REQUIRED: &str = "请配置网易云开放平台凭据";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Recommendation {
    Daily,
    Fm,
}

impl Recommendation {
    pub fn name(self) -> &'static str {
        match self {
            Self::Daily => "每日推荐",
            Self::Fm => "私人漫游",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Fm => "fm",
        }
    }

    pub fn identity(self, platform: &str, account: &str) -> SourceIdentity {
        SourceIdentity::new(
            platform,
            &format!("account-{}-{account}", self.key()),
            "playlist",
        )
    }
}

#[derive(Clone, Copy)]
pub struct Adapter {
    pub platform: &'static str,
    pub likes: bool,
    pub recommendations: &'static [Recommendation],
    pub setup_url: &'static str,
    cli_entry: &'static str,
}

pub const ADAPTERS: &[Adapter] = &[Adapter {
    platform: names::NETEASE,
    likes: true,
    recommendations: &[Recommendation::Daily, Recommendation::Fm],
    setup_url: SETUP_URL,
    cli_entry: "@music163/ncm-cli/dist/index.js",
}];

pub fn adapter(platform: &str) -> Option<Adapter> {
    ADAPTERS
        .iter()
        .copied()
        .find(|adapter| adapter.platform == platform)
}

pub fn managed_recommendation(source: &SourceIdentity) -> Option<(Recommendation, &str)> {
    let provider = adapter(&source.platform)?;
    if source.source_kind != "playlist" {
        return None;
    }
    let (kind, account) = source.source_id.strip_prefix("account-")?.split_once('-')?;
    let kind = provider
        .recommendations
        .iter()
        .copied()
        .find(|entry| entry.key() == kind)?;
    numeric_id(account).then_some((kind, account))
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    pub name: String,
}

fn profile_path(root: &Path, provider: Adapter) -> PathBuf {
    root.join("settings/accounts")
        .join(format!("{}.json", provider.platform))
}

pub fn known_profile(root: &Path, platform: &str) -> Option<Profile> {
    let profile: Profile =
        serde_json::from_slice(&std::fs::read(profile_path(root, adapter(platform)?)).ok()?)
            .ok()?;
    numeric_id(&profile.id).then_some(profile)
}

pub fn saved_account(root: &Path, platform: &str) -> Option<String> {
    known_profile(root, platform).map(|profile| profile.id)
}

pub fn remember_profile(
    root: &Path,
    provider: Adapter,
    profile: Option<&Profile>,
) -> Result<(), String> {
    let path = profile_path(root, provider);
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|_| "无法保存账号状态")?;
    let data = serde_json::to_vec(&profile).map_err(|_| "无法保存账号状态")?;
    atomic_write(&path, &data).map_err(|_| "无法保存账号状态".into())
}

pub struct Cli {
    node: PathBuf,
    script: PathBuf,
}

impl Adapter {
    pub fn cli(self) -> Option<Cli> {
        let path = env::var_os("PATH").unwrap_or_default();
        let directories = env::split_paths(&path).collect::<Vec<_>>();
        let node_name = if cfg!(windows) { "node.exe" } else { "node" };
        let node = directories
            .iter()
            .map(|dir| dir.join(node_name))
            .find(|path| path.is_file())?;
        let script = directories
            .iter()
            .cloned()
            .chain(env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("npm")))
            .flat_map(|dir| [dir.join("node_modules"), dir.join("../lib/node_modules")])
            .map(|dir| dir.join(self.cli_entry))
            .find(|path| path.is_file())?;
        Some(Cli { node, script })
    }
}

impl Cli {
    async fn output(&self, args: &[&str]) -> Result<Output, String> {
        let mut process = tokio::process::Command::new(&self.node);
        process.arg(&self.script).args(args).kill_on_drop(true);
        #[cfg(windows)]
        process.creation_flags(0x08000000);
        tokio::time::timeout(Duration::from_secs(22), process.output())
            .await
            .map_err(|_| "网易云 CLI 响应超时")?
            .map_err(|_| "无法启动网易云 CLI".into())
    }

    async fn json(&self, args: &[&str]) -> Result<Value, String> {
        let out = self.output(args).await?;
        let value = decode_json(&out.stdout).ok_or_else(|| cli_error(&out))?;
        if !out.status.success() || failed_response(&value) {
            return Err(cli_error(&out));
        }
        Ok(value)
    }

    pub async fn profile(&self) -> Result<Option<Profile>, String> {
        let status = self.output(&["login", "--check"]).await?;
        if needs_setup(&status) {
            return Err(SETUP_REQUIRED.into());
        }
        if signed_out(&status) {
            return Ok(None);
        }
        if status.status.success() {
            if let Some(profile) = decode_json(&status.stdout)
                .filter(|value| !failed_response(value))
                .as_ref()
                .and_then(parse_profile)
            {
                return Ok(Some(profile));
            }
        }
        let value = self
            .output(&["user", "info", "--userInput", "读取账号信息"])
            .await?;
        if signed_out(&value) {
            return Ok(None);
        }
        if !value.status.success() {
            return Err(cli_error(&value));
        }
        let profile = decode_json(&value.stdout)
            .filter(|value| !failed_response(value))
            .as_ref()
            .and_then(parse_profile);
        profile.map(Some).ok_or_else(|| cli_error(&value))
    }

    pub fn authorize(&self) -> Result<tokio::process::Child, String> {
        let mut command = tokio::process::Command::new(&self.node);
        command.arg(&self.script).arg("login").kill_on_drop(true);
        // The official interactive command renders the QR code in its own console.
        #[cfg(windows)]
        command.creation_flags(0x00000010);
        command.spawn().map_err(|_| "无法打开网易云扫码窗口".into())
    }

    pub async fn logout(&self) -> Result<(), String> {
        let output = self.output(&["logout"]).await?;
        if output.status.success()
            && !decode_json(&output.stdout)
                .as_ref()
                .is_some_and(failed_response)
        {
            Ok(())
        } else {
            Err(cli_error(&output))
        }
    }

    pub async fn recommendation(
        &self,
        account: &str,
        kind: Recommendation,
    ) -> Result<Value, String> {
        self.require_account(account).await?;
        let value = self
            .json(&["recommend", kind.key(), "--userInput", kind.name()])
            .await?;
        let tracks = tracks(&value).ok_or("网易云未返回推荐曲目")?;
        let mut ids = std::collections::HashSet::new();
        let mut rows = Vec::new();
        let mut cover = "";
        for track in tracks {
            let track = track.get("song").unwrap_or(track);
            if track["visible"].as_bool() == Some(false)
                || track["plLevel"].as_str() == Some("none")
            {
                continue;
            }
            let id = track_id(track).ok_or("推荐中有无法识别的歌曲")?;
            if !ids.insert(id.clone()) {
                continue;
            }
            if cover.is_empty() {
                cover = ["coverUrl", "albumPicUrl", "picUrl"]
                    .iter()
                    .find_map(|key| track[*key].as_str())
                    .or_else(|| track["album"]["picUrl"].as_str())
                    .unwrap_or("");
            }
            rows.push(json!({"id":id,"encrypted_id":encrypted_id(track)}));
        }
        if rows.is_empty() {
            return Err("网易云未返回可用的推荐曲目".into());
        }
        Ok(json!({"playlist_album_name":kind.name(),"cover_url":cover,
            "song_ids":rows.iter().map(|row| &row["id"]).collect::<Vec<_>>(),"tracks_info":rows}))
    }

    pub async fn favorites(&self) -> Result<std::collections::HashSet<String>, String> {
        let mut value = self
            .json(&["user", "favorite", "--userInput", "读取喜欢的音乐"])
            .await?;
        if tracks(&value).is_none() {
            let playlist = ["playlist", "data", "result"]
                .iter()
                .find_map(|key| encrypted_id(&value[*key]))
                .or_else(|| encrypted_id(&value))
                .ok_or("无法读取喜欢状态")?;
            value = self
                .json(&[
                    "playlist",
                    "tracks",
                    "--playlistId",
                    playlist,
                    "--userInput",
                    "读取喜欢的音乐",
                ])
                .await?;
        }
        let items = tracks(&value).ok_or("无法读取喜欢状态")?;
        items
            .iter()
            .map(|item| {
                track_id(item.get("song").unwrap_or(item))
                    .or_else(|| id_value(item))
                    .ok_or_else(|| "无法读取喜欢状态".into())
            })
            .collect()
    }

    pub async fn resolve_song(
        &self,
        id: &str,
        title: &str,
        artist: &str,
    ) -> Result<String, String> {
        let keyword = format!("{title} {artist}");
        let output = self
            .json(&[
                "search",
                "song",
                "--keyword",
                &keyword,
                "--userInput",
                "查找当前歌曲",
            ])
            .await?;
        tracks(&output)
            .into_iter()
            .flatten()
            .find_map(|song| {
                (track_id(song).as_deref() == Some(id))
                    .then(|| encrypted_id(song))
                    .flatten()
                    .map(str::to_owned)
            })
            .ok_or("无法核对当前歌曲的网易云标识".into())
    }

    pub async fn set_like(&self, song: &str, liked: bool) -> Result<(), String> {
        let action = if liked { "like" } else { "dislike" };
        self.json(&[
            "song",
            action,
            "--songId",
            song,
            "--userInput",
            if liked {
                "喜欢当前歌曲"
            } else {
                "取消喜欢当前歌曲"
            },
        ])
        .await?;
        Ok(())
    }

    pub async fn require_account(&self, account: &str) -> Result<(), String> {
        if self
            .profile()
            .await?
            .is_some_and(|profile| profile.id == account)
        {
            Ok(())
        } else {
            Err("请重新登录该网易云账号".into())
        }
    }
}

fn decode_json(bytes: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(bytes).ok()?;
    let start = text
        .char_indices()
        .filter(|(_, c)| matches!(c, '{' | '['))
        .map(|(i, _)| i);
    start
        .filter_map(|index| {
            serde_json::Deserializer::from_str(&text[index..])
                .into_iter::<Value>()
                .next()?
                .ok()
        })
        .next()
}

fn failed_response(value: &Value) -> bool {
    value["success"].as_bool() == Some(false)
        || ["code", "errcode"].iter().any(|key| {
            value[*key]
                .as_i64()
                .is_some_and(|code| !matches!(code, 0 | 200))
        })
}

fn has_message(out: &Output, messages: &[&str]) -> bool {
    [&out.stdout, &out.stderr].iter().any(|bytes| {
        let normalized = String::from_utf8_lossy(bytes).to_lowercase();
        messages.iter().any(|message| normalized.contains(message))
    })
}

fn signed_out_response(value: &Value) -> bool {
    ["loggedIn", "isLoggedIn", "logged_in"]
        .iter()
        .any(|key| value[*key].as_bool() == Some(false))
        || ["data", "result"]
            .iter()
            .any(|key| value.get(*key).is_some_and(signed_out_response))
}

fn signed_out(out: &Output) -> bool {
    has_message(
        out,
        &[
            "未登录",
            "请先登录",
            "登录已过期",
            "未授权",
            "not logged in",
        ],
    ) || decode_json(&out.stdout).as_ref().is_some_and(signed_out_response)
}

fn needs_setup(out: &Output) -> bool {
    has_message(
        out,
        &[
            "api key 未设置",
            "未配置",
            "请先配置",
            "ncm-cli configure",
            "missing appid",
            "missing privatekey",
        ],
    )
}

fn cli_error(out: &Output) -> String {
    if needs_setup(out) {
        SETUP_REQUIRED
    } else if signed_out(out) {
        "请登录网易云音乐"
    } else if has_message(out, &["请求总量超限"]) {
        "网易云请求总量超限"
    } else {
        "网易云 CLI 未能完成操作"
    }
    .into()
}

fn parse_profile(value: &Value) -> Option<Profile> {
    for key in ["profile", "user", "userInfo", "account", "data", "result"] {
        if let Some(profile) = value.get(key).and_then(parse_profile) {
            return Some(profile);
        }
    }
    let id = ["userId", "uid", "user_id", "originalId", "id"]
        .iter()
        .find_map(|key| id_value(&value[*key]))?;
    let name = ["nickname", "nickName", "name", "userName"]
        .iter()
        .find_map(|key| value[*key].as_str())
        .filter(|text| !text.trim().is_empty())
        .unwrap_or(&id)
        .to_owned();
    Some(Profile { id, name })
}

fn tracks(value: &Value) -> Option<&Vec<Value>> {
    value.as_array().or_else(|| {
        [
            "songs",
            "dailySongs",
            "fmSongs",
            "tracks",
            "songList",
            "songIds",
            "trackIds",
            "list",
            "items",
            "data",
            "result",
            "playlist",
        ]
        .iter()
        .find_map(|key| value.get(key).and_then(tracks))
    })
}

fn numeric_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn id_value(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|id| numeric_id(id))
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|id| id.to_string()))
}

fn track_id(value: &Value) -> Option<String> {
    ["originalId", "original_id", "songId", "id"]
        .iter()
        .find_map(|key| id_value(&value[*key]))
}

pub fn encrypted_id(value: &Value) -> Option<&str> {
    ["encryptedId", "encrypted_id", "encryptId", "id", "songId"]
        .iter()
        .filter_map(|key| value[*key].as_str())
        .filter(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .next()
}
