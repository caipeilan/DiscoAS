//! 音乐（发现）设置。
//!
//! 对照：Python 版 `settings/music_setting.py` 的 `PASetting` + `PlaylistAlbum`。
//!
//! 保留旧版 music_setting.json 字段，新选项可选，使老用户数据可直接读取。
//! 字段缺失时用 serde default 兜底（对照旧版 `.get(key, default)`）。

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::discovery_keybindings::DiscoveryKeybindings;
use crate::error::AppResult;

pub const MAX_HISTORY_LIMIT: u32 = 10_000;
pub const MAX_PRELOAD_BATCHES: u32 = 39;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DiscoveryWeighting {
    pub enabled: bool,
    pub base_weight: f64,
    pub discovered_penalty: f64,
    pub selected_penalty: f64,
    pub recovery_batches: u32,
    pub boost_after_batches: u32,
    pub boost_per_batch: f64,
    pub max_weight: f64,
}
impl Default for DiscoveryWeighting {
    fn default() -> Self {
        Self {
            enabled: false,
            base_weight: 100.0,
            discovered_penalty: 20.0,
            selected_penalty: 40.0,
            recovery_batches: 5,
            boost_after_batches: 10,
            boost_per_batch: 5.0,
            max_weight: 500.0,
        }
    }
}
impl DiscoveryWeighting {
    pub fn validate(&self) -> Result<(), String> {
        let mut normalized = self.clone();
        normalized.normalize();
        if &normalized == self {
            Ok(())
        } else {
            Err("错误：发现权重设置超出范围".into())
        }
    }
    pub fn normalize(&mut self) {
        let defaults = Self::default();
        self.base_weight = finite_clamp(self.base_weight, 1.0, 10_000.0, defaults.base_weight);
        self.discovered_penalty = finite_clamp(
            self.discovered_penalty,
            0.0,
            10_000.0,
            defaults.discovered_penalty,
        );
        self.selected_penalty = finite_clamp(
            self.selected_penalty,
            0.0,
            10_000.0,
            defaults.selected_penalty,
        );
        self.recovery_batches = self.recovery_batches.clamp(1, 10_000);
        self.boost_after_batches = self
            .boost_after_batches
            .clamp(self.recovery_batches, 10_000);
        self.boost_per_batch = finite_clamp(
            self.boost_per_batch,
            0.0,
            10_000.0,
            defaults.boost_per_batch,
        );
        self.max_weight = finite_clamp(
            self.max_weight,
            self.base_weight,
            100_000.0,
            defaults.max_weight,
        );
    }
}

fn finite_clamp(value: f64, minimum: f64, maximum: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value.clamp(minimum, maximum)
    } else {
        fallback.clamp(minimum, maximum)
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryWeightingMode {
    #[default]
    None,
    Traditional,
    Ranked,
    Rotation,
}

/// Relative rank weights for the ranked discovery mode. The hard window and
/// the soft band are expressed in songs; optional cooling and revival are in
/// platform discovery rounds.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RankedWeighting {
    pub soft_band: u32,
    pub time_cooling: bool,
    pub time_cooling_strength: f64,
    pub time_cooling_batches: u32,
    pub revival: bool,
    pub revival_gain: f64,
    pub revival_wait: u32,
    pub revival_span: u32,
}
impl Default for RankedWeighting {
    fn default() -> Self {
        Self {
            soft_band: 20,
            time_cooling: false,
            time_cooling_strength: 0.85,
            time_cooling_batches: 50,
            revival: false,
            revival_gain: 0.5,
            revival_wait: 200,
            revival_span: 200,
        }
    }
}
impl RankedWeighting {
    pub fn validate(&self) -> Result<(), String> {
        let mut normalized = self.clone();
        normalized.normalize();
        if &normalized == self {
            Ok(())
        } else {
            Err("错误：排序加权设置超出范围".into())
        }
    }
    pub fn normalize(&mut self) {
        let defaults = Self::default();
        self.soft_band = self.soft_band.min(MAX_HISTORY_LIMIT);
        self.time_cooling_strength =
            finite_clamp(self.time_cooling_strength, 0.0, 0.95, defaults.time_cooling_strength);
        self.time_cooling_batches = self.time_cooling_batches.clamp(1, 10_000);
        self.revival_gain = finite_clamp(self.revival_gain, 0.0, 2.0, defaults.revival_gain);
        self.revival_wait = self.revival_wait.min(10_000);
        self.revival_span = self.revival_span.clamp(1, 10_000);
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum HistoryExclusion {
    #[default]
    Off,
    Selected,
    Discovered,
}

/// 单个歌单/专辑配置。对照旧版 `PlaylistAlbum`。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SourceConfig {
    /// 平台名使用 `platforms::names` 中的稳定标识。
    #[serde(rename = "name")]
    pub platform: String,
    /// 歌单/专辑 ID
    #[serde(rename = "playlist_album_id")]
    pub source_id: String,
    /// 类型：playlist | album
    #[serde(rename = "typename", default = "default_source_kind")]
    pub source_kind: String,
    /// 歌单/专辑名称（加载后填充）
    #[serde(default)]
    #[serde(rename = "playlist_album_name")]
    pub title: String,
    /// 备注
    #[serde(default)]
    #[serde(rename = "playlist_album_remark")]
    pub remark: String,
    /// 更新时间戳
    #[serde(default)]
    #[serde(rename = "update_time")]
    pub updated_at: String,
    /// 是否启用。已启用的来源必须属于同一平台。
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceIdentity {
    pub platform: String,
    #[serde(rename = "id")]
    pub source_id: String,
    #[serde(rename = "kind")]
    pub source_kind: String,
}

impl SourceIdentity {
    pub fn new(platform: &str, source_id: &str, source_kind: &str) -> Self {
        Self {
            platform: platform.into(),
            source_id: source_id.into(),
            source_kind: source_kind.into(),
        }
    }

    pub fn matches(&self, source: &SourceConfig) -> bool {
        self.platform == source.platform && self.source_id == source.source_id
            && self.source_kind == source.source_kind
    }
}

impl From<&SourceConfig> for SourceIdentity {
    fn from(source: &SourceConfig) -> Self {
        Self::new(&source.platform, &source.source_id, &source.source_kind)
    }
}

fn default_source_kind() -> String {
    "playlist".to_string()
}

/// 音乐设置。对照旧版 `PASetting`。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MusicSetting {
    /// 发现的歌曲数量
    #[serde(rename = "number_of_discovered_songs")]
    pub normal_song_count: u32,
    /// 是否包含神秘歌曲
    #[serde(rename = "have_mystery_song")]
    pub mystery_songs_enabled: bool,
    /// 神秘歌曲数量
    #[serde(rename = "num_of_mystery_song")]
    pub mystery_song_count: u32,
    /// 神秘歌曲封面 URL 或本地路径
    #[serde(rename = "mystery_song_cover")]
    pub mystery_cover: String,
    /// 缓存批数，0 = 禁用预加载
    #[serde(rename = "cache_batches")]
    pub preload_batch_count: u32,
    #[serde(rename = "preload_deduplication")]
    pub deduplicate_preloaded_batches: bool,
    /// Legacy absolute weighting configuration, used by `Traditional` mode.
    pub discovery_weighting: DiscoveryWeighting,
    /// Selects the active weighting model; the legacy enabled flag stays in sync.
    pub weighting_mode: DiscoveryWeightingMode,
    /// Relative rank weighting used by `weighting_mode == Ranked`.
    pub ranked_weighting: RankedWeighting,
    pub replacement_limit: u32,
    /// 取消后是否刷新
    #[serde(rename = "refreshing_after_cancel")]
    pub refresh_on_cancel: bool,
    /// 全局快捷键
    #[serde(rename = "shortcut_key")]
    pub discovery_shortcut: String,
    /// Keyboard controls active only while the discovery interface is visible.
    pub discovery_keybindings: DiscoveryKeybindings,
    pub hand: crate::hand::HandSettings,
    pub hand_discovery: crate::hand::HandDiscoverySettings,
    /// Recent songs excluded from discovery; existing settings keep exclusion disabled.
    #[serde(rename = "history_exclusion")]
    pub recent_exclusion_mode: HistoryExclusion,
    /// Recent songs excluded per platform; retention is fixed at 10,000 unique songs.
    #[serde(rename = "history_limit")]
    pub recent_exclusion_limit: u32,
    /// 歌单/专辑列表
    #[serde(rename = "playlist_albums")]
    pub sources: Vec<SourceConfig>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub source_stars: Vec<SourceIdentity>,
}

impl Default for MusicSetting {
    /// 对应旧版 `create_default_setting()` 的内容。
    fn default() -> Self {
        Self {
            normal_song_count: 3,
            mystery_songs_enabled: true,
            mystery_song_count: 1,
            mystery_cover: String::new(),
            preload_batch_count: 2,
            deduplicate_preloaded_batches: false,
            discovery_weighting: DiscoveryWeighting::default(),
            weighting_mode: DiscoveryWeightingMode::None,
            ranked_weighting: RankedWeighting::default(),
            replacement_limit: 1,
            refresh_on_cancel: false,
            discovery_shortcut: "Alt+D".to_string(),
            discovery_keybindings: DiscoveryKeybindings::default(),
            hand: crate::hand::HandSettings::default(),
            hand_discovery: crate::hand::HandDiscoverySettings::default(),
            recent_exclusion_mode: HistoryExclusion::Off,
            recent_exclusion_limit: 200,
            sources: Vec::new(),
            source_stars: Vec::new(),
        }
    }
}

impl MusicSetting {
    pub fn active_platform(&self) -> Option<&str> {
        self.sources.iter().find(|source| source.enabled).map(|source| source.platform.as_str())
    }

    pub fn enabled_sources(&self) -> impl Iterator<Item = &SourceConfig> {
        let platform = self.active_platform();
        self.sources.iter().filter(move |source| source.enabled && Some(source.platform.as_str()) == platform)
    }

    /// Whether prepared discovery work remains valid under another configuration.
    /// Source titles/remarks, inactive sources and keyboard bindings do not change
    /// the sampled cards. All other fields, including future additions, remain in
    /// the conservative comparison until explicitly classified as presentation-only.
    pub fn has_same_discovery_configuration(&self, other: &Self) -> bool {
        let identities = |setting: &Self| {
            setting.enabled_sources().map(SourceIdentity::from).collect::<std::collections::BTreeSet<_>>()
        };
        if identities(self) != identities(other) {
            return false;
        }
        let comparable = |setting: &Self| {
            let mut copy = setting.clone();
            copy.sources.clear();
            copy.source_stars.clear();
            copy.discovery_shortcut.clear();
            copy.discovery_keybindings = DiscoveryKeybindings::default();
            let hand_enabled = copy.hand.enabled;
            copy.hand = crate::hand::HandSettings::default();
            copy.hand.enabled = hand_enabled;
            copy.hand_discovery = crate::hand::HandDiscoverySettings::default();
            copy
        };
        comparable(self) == comparable(other)
    }

    /// 纯函数版加载（测试用，不依赖 AppHandle）。
    pub fn load_from_path(path: &Path) -> AppResult<Self> {
        load_from_path(path)
    }

    /// 纯函数版保存（测试用）。应用互斥 enabled 校验后写盘。
    pub fn save_to_path(&self, path: &Path) -> AppResult<()> {
        let mut copy = self.clone();
        copy.normalize_enabled_exclusivity();
        copy.normalize_preferences();
        std::fs::create_dir_all(
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )?;
        let json = serde_json::to_string_pretty(&copy)?;
        crate::platforms::storage::atomic_write(path, json.as_bytes())?;
        Ok(())
    }

    /// 第一个启用项决定平台，同平台的其他启用项一并保留。
    pub fn normalize_enabled_exclusivity(&mut self) {
        let platform = self.active_platform().map(str::to_owned);
        for source in &mut self.sources {
            source.enabled &= Some(source.platform.as_str()) == platform.as_deref();
        }
    }

    /// Resolved weighting model. A settings file that predates `weighting_mode`
    /// keeps the legacy `discovery_weighting.enabled` switch.
    pub fn weighting_mode(&self) -> DiscoveryWeightingMode {
        if self.weighting_mode == DiscoveryWeightingMode::None
            && self.discovery_weighting.enabled
        {
            DiscoveryWeightingMode::Traditional
        } else {
            self.weighting_mode
        }
    }

    pub fn normalize_preferences(&mut self) {
        if !crate::hand::AUTO_PLAY_AVAILABLE {
            self.hand.auto_play_enabled = false;
        }
        if let Some(source) = self.sources.iter().find(|source| source.enabled) {
            self.hand.auto_play_detection =
                self.hand.auto_play_detection.for_platform(&source.platform);
        }
        self.recent_exclusion_limit = self.recent_exclusion_limit.min(MAX_HISTORY_LIMIT);
        self.preload_batch_count = self.preload_batch_count.min(MAX_PRELOAD_BATCHES);
        self.replacement_limit = self.replacement_limit.min(100);
        self.weighting_mode = self.weighting_mode();
        self.discovery_weighting.enabled =
            self.weighting_mode == DiscoveryWeightingMode::Traditional;
        self.discovery_weighting.normalize();
        self.ranked_weighting.normalize();
    }
}

/// 纯函数加载。对照旧版 `load()`：文件不存在 → 写默认；存在 → 反序列化。
fn load_from_path(path: &Path) -> AppResult<MusicSetting> {
    if !path.exists() {
        let default = MusicSetting::default();
        // 对照旧版构造时创建默认文件的行为
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            })?;
        }
        let json = serde_json::to_string_pretty(&default)?;
        crate::platforms::storage::atomic_write(path, json.as_bytes())?;
        return Ok(default);
    }
    let content = std::fs::read_to_string(path)?;
    let mut setting: MusicSetting = serde_json::from_str(&content)?;
    setting.normalize_enabled_exclusivity();
    setting.normalize_preferences();
    Ok(setting)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_names_keep_existing_settings_and_source_json_compatible() {
        let settings: MusicSetting = serde_json::from_value(serde_json::json!({
            "number_of_discovered_songs": 5, "cache_batches": 0, "history_limit": 350,
            "hand": { "auto_play": true, "edge_distance": -12, "position": 25, "overlap": 60, "tilt": 8 },
            "playlist_albums": [{ "name": "QQMusic", "playlist_album_id": "00123", "typename": "album",
                "playlist_album_name": "标题", "playlist_album_remark": "备注", "update_time": "123", "enabled": true }]
        })).unwrap();
        assert_eq!(settings.normal_song_count, 5);
        assert_eq!(settings.preload_batch_count, 0);
        assert_eq!(settings.recent_exclusion_limit, 350);
        assert_eq!(settings.hand.position_percent, 25.0);
        assert_eq!(settings.sources[0].platform, "QQMusic");
        assert_eq!(settings.sources[0].source_id, "00123");
        assert_eq!(settings.sources[0].title, "标题");
        let wire = serde_json::to_value(&settings).unwrap();
        assert_eq!(wire["number_of_discovered_songs"], 5);
        assert_eq!(wire["history_limit"], 350);
        assert_eq!(wire["hand"]["position"], 25.0);
        assert_eq!(wire["hand"]["auto_play"], true);
        assert_eq!(wire["playlist_albums"][0]["name"], "QQMusic");
        assert_eq!(wire["playlist_albums"][0]["playlist_album_name"], "标题");
        assert!(wire.get("sources").is_none());
        assert!(wire["hand"].get("position_percent").is_none());
        assert_eq!(serde_json::from_value::<MusicSetting>(wire).unwrap(), settings);
    }

    #[test]
    fn auto_play_preference_survives_load_and_save() {
        let path = std::env::temp_dir().join(format!(
            "discoas-auto-play-disabled-{}.json",
            rand::random::<u64>()
        ));
        std::fs::write(
            &path,
            r#"{"hand":{"enabled":true,"auto_play":true,"auto_play_position":"last"}}"#,
        )
        .unwrap();
        let mut settings = MusicSetting::load_from_path(&path).unwrap();
        assert!(settings.hand.enabled);
        assert!(settings.hand.auto_play_enabled);
        assert_eq!(
            settings.hand.auto_play_position,
            crate::hand::AutoPlayPosition::Last
        );
        settings.hand.auto_play_enabled = true;
        settings.save_to_path(&path).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["hand"]["auto_play"], true);
        assert_eq!(saved["hand"]["enabled"], true);
        assert_eq!(saved["hand"]["auto_play_position"], "last");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn discovery_configuration_ignores_bindings_and_source_metadata_but_keeps_behavior_fields() {
        let original: MusicSetting = serde_json::from_value(serde_json::json!({
            "playlist_albums": [{
                "name": "Spotify", "playlist_album_id": "same", "typename": "playlist",
                "playlist_album_name": "Old name", "enabled": true
            }]
        }))
        .unwrap();
        let mut edited = original.clone();
        edited.discovery_shortcut = "Ctrl+Shift+D".into();
        edited.discovery_keybindings.up = "ArrowUp".into();
        edited.hand_discovery.enabled = true;
        edited.hand_discovery.text_outline_width = 0.7;
        edited.sources[0].title = "New name".into();
        edited.sources[0].remark = "Only a remark".into();
        edited.sources[0].updated_at = "later".into();
        let mut inactive = edited.sources[0].clone();
        inactive.enabled = false;
        inactive.platform = "QQMusic".into();
        edited.sources.insert(0, inactive);
        assert!(original.has_same_discovery_configuration(&edited));
        assert!(edited.has_same_discovery_configuration(&original));

        for (field, value) in [
            ("number_of_discovered_songs", serde_json::json!(8)),
            ("have_mystery_song", serde_json::json!(false)),
            ("num_of_mystery_song", serde_json::json!(2)),
            ("mystery_song_cover", serde_json::json!("another.png")),
            ("cache_batches", serde_json::json!(5)),
            ("preload_deduplication", serde_json::json!(true)),
            ("replacement_limit", serde_json::json!(4)),
            ("refreshing_after_cancel", serde_json::json!(true)),
            ("history_exclusion", serde_json::json!("selected")),
            ("history_limit", serde_json::json!(50)),
        ] {
            let mut changed = serde_json::to_value(&edited).unwrap();
            changed[field] = value;
            let changed: MusicSetting = serde_json::from_value(changed).unwrap();
            assert!(
                !original.has_same_discovery_configuration(&changed),
                "{field}"
            );
        }
        edited.discovery_weighting.enabled = true;
        assert!(!original.has_same_discovery_configuration(&edited));
        edited.discovery_weighting.enabled = false;
        edited.weighting_mode = DiscoveryWeightingMode::Traditional;
        assert!(!original.has_same_discovery_configuration(&edited));
        edited.weighting_mode = DiscoveryWeightingMode::None;
        edited.ranked_weighting.soft_band = 50;
        assert!(!original.has_same_discovery_configuration(&edited));
        edited.ranked_weighting.soft_band = RankedWeighting::default().soft_band;
        for field in ["name", "playlist_album_id", "typename", "enabled"] {
            let mut changed = serde_json::to_value(&edited).unwrap();
            changed["playlist_albums"][1][field] = match field {
                "name" => serde_json::json!("QQMusic"),
                "playlist_album_id" => serde_json::json!("another"),
                "typename" => serde_json::json!("album"),
                _ => serde_json::json!(false),
            };
            let changed: MusicSetting = serde_json::from_value(changed).unwrap();
            assert!(
                !original.has_same_discovery_configuration(&changed),
                "{field}"
            );
        }
    }

    /// Legacy-shaped synthetic preferences preserve compatibility without personal data.
    #[test]
    fn loads_legacy_user_data() {
        let json = r#"{
            "number_of_discovered_songs": 3,
            "have_mystery_song": true,
            "num_of_mystery_song": 1,
            "mystery_song_cover": "D:/MusicApp/assets/question.png",
            "cache_batches": 2,
            "refreshing_after_cancel": true,
            "shortcut_key": "Alt+D",
            "playlist_albums": [
                {
                    "name": "NeteaseCloudMusic",
                    "playlist_album_id": "10000001",
                    "typename": "playlist",
                    "playlist_album_name": "Compatibility test playlist",
                    "enabled": true
                },
                {
                    "name": "Spotify",
                    "playlist_album_id": "5WeGi6mozFSiTXVDg319GA",
                    "typename": "album",
                    "enabled": false
                }
            ]
        }"#;
        let s: MusicSetting = serde_json::from_str(json).unwrap();
        assert_eq!(s.normal_song_count, 3);
        assert!(s.mystery_songs_enabled);
        assert_eq!(s.discovery_shortcut, "Alt+D");
        assert_eq!(s.discovery_keybindings, DiscoveryKeybindings::default());
        assert_eq!(s.sources.len(), 2);
        assert_eq!(
            s.hand_discovery,
            crate::hand::HandDiscoverySettings::default()
        );
        assert!(s.sources[0].enabled);
        assert!(!s.sources[1].enabled);
        assert_eq!(s.sources[1].platform, "Spotify");
    }

    /// 缺字段时用 serde default 兜底（对照旧版 .get(key, default)）。
    #[test]
    fn missing_fields_use_defaults() {
        // 完全空的 playlist_albums，typename 应默认为 "playlist"
        let json = r#"{
            "number_of_discovered_songs": 5,
            "have_mystery_song": false,
            "num_of_mystery_song": 0,
            "mystery_song_cover": "",
            "cache_batches": 0,
            "refreshing_after_cancel": false,
            "shortcut_key": "Ctrl+P",
            "playlist_albums": [{"name": "QQMusic", "playlist_album_id": "123"}]
        }"#;
        let s: MusicSetting = serde_json::from_str(json).unwrap();
        let pa = &s.sources[0];
        assert_eq!(pa.source_kind, "playlist"); // 默认值
        assert_eq!(pa.enabled, false); // 默认值
        assert_eq!(pa.title, ""); // 默认值
        assert_eq!(s.recent_exclusion_mode, HistoryExclusion::Off);
        assert_eq!(s.recent_exclusion_limit, 200);
        assert_eq!(s.discovery_keybindings, DiscoveryKeybindings::default());
    }

    /// 互斥 enabled 校验：多个 enabled 时只保留第一个。
    #[test]
    fn enabled_exclusivity_keeps_first() {
        let mut s = MusicSetting::default();
        s.sources = vec![
            SourceConfig {
                platform: "A".into(),
                source_id: "1".into(),
                source_kind: "playlist".into(),
                title: String::new(),
                remark: String::new(),
                updated_at: String::new(),
                enabled: true,
            },
            SourceConfig {
                platform: "B".into(),
                source_id: "2".into(),
                source_kind: "playlist".into(),
                title: String::new(),
                remark: String::new(),
                updated_at: String::new(),
                enabled: true, // 第二个也启用
            },
        ];
        s.normalize_enabled_exclusivity();
        assert!(s.sources[0].enabled);
        assert!(!s.sources[1].enabled);
    }

    /// 默认设置写入磁盘后能被读回，且内容符合预期。
    #[test]
    fn default_roundtrips() {
        let dir = std::env::temp_dir();
        let path = dir.join("discoas_test_music_default.json");
        let _ = std::fs::remove_file(&path);

        // load 不存在的文件 → 自动创建默认
        let created = MusicSetting::load_from_path(&path).unwrap();
        assert_eq!(created, MusicSetting::default());

        // 再次 load 应得到相同内容
        let reloaded = MusicSetting::load_from_path(&path).unwrap();
        assert_eq!(created, reloaded);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn new_controls_keep_legacy_defaults_and_validate_weight_relationships() {
        let setting: MusicSetting = serde_json::from_str("{}").unwrap();
        assert!(!setting.deduplicate_preloaded_batches);
        assert!(!setting.discovery_weighting.enabled);
        assert_eq!(setting.replacement_limit, 1);
        assert_eq!(setting.discovery_keybindings.replace, "R");
        let mut invalid = DiscoveryWeighting {
            base_weight: 0.0,
            recovery_batches: 0,
            boost_after_batches: 0,
            max_weight: 0.0,
            ..Default::default()
        };
        assert!(invalid.validate().is_err());
        invalid.normalize();
        assert!(invalid.validate().is_ok());
        assert_eq!(invalid.base_weight, 1.0);
        assert_eq!(invalid.recovery_batches, 1);
        assert_eq!(invalid.boost_after_batches, 1);
        assert_eq!(invalid.max_weight, 1.0);
        let mut invalid = DiscoveryWeighting::default();
        invalid.boost_after_batches = invalid.recovery_batches - 1;
        assert!(invalid.validate().is_err());
        invalid = DiscoveryWeighting::default();
        invalid.max_weight = invalid.base_weight - 1.0;
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn weight_decimals_roundtrip_and_legacy_integer_fields_still_load() {
        let legacy: DiscoveryWeighting = serde_json::from_str(
            r#"{"enabled":true,"base_weight":100,"discovered_penalty":20,"selected_penalty":40,"recovery_batches":5,"boost_after_batches":10,"boost_per_batch":5,"max_weight":500}"#,
        )
        .unwrap();
        assert_eq!(legacy.base_weight, 100.0);
        assert!(legacy.validate().is_ok());
        let settings = MusicSetting {
            weighting_mode: DiscoveryWeightingMode::Traditional,
            discovery_weighting: DiscoveryWeighting {
                enabled: true,
                base_weight: 100.125,
                discovered_penalty: 20.75,
                selected_penalty: 40.0625,
                boost_per_batch: 0.025,
                max_weight: 500.375,
                ..Default::default()
            },
            ..Default::default()
        };
        let path = std::env::temp_dir().join(format!(
            "discoas-decimal-weights-{}.json",
            rand::random::<u64>()
        ));
        settings.save_to_path(&path).unwrap();
        assert_eq!(MusicSetting::load_from_path(&path).unwrap(), settings);
        std::fs::remove_file(path).unwrap();
        assert!(serde_json::from_str::<DiscoveryWeighting>(r#"{"recovery_batches":1.5}"#).is_err());
    }

    #[test]
    fn continuous_weight_fields_reject_invalid_values_and_normalize_safely() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.5, 1e30] {
            for field in 0..5 {
                let mut invalid = DiscoveryWeighting::default();
                match field {
                    0 => invalid.base_weight = value,
                    1 => invalid.discovered_penalty = value,
                    2 => invalid.selected_penalty = value,
                    3 => invalid.boost_per_batch = value,
                    _ => invalid.max_weight = value,
                }
                assert!(invalid.validate().is_err());
                invalid.normalize();
                assert!(invalid.validate().is_ok());
            }
        }
        let valid = DiscoveryWeighting {
            base_weight: 1.125,
            max_weight: 1.125,
            discovered_penalty: 0.0,
            selected_penalty: 0.125,
            boost_per_batch: 0.0,
            ..Default::default()
        };
        assert!(valid.validate().is_ok());
        let mut normalized = valid.clone();
        normalized.normalize();
        assert_eq!(normalized, valid);
    }

    #[test]
    fn legacy_enabled_weighting_migrates_to_traditional_and_modes_sync_the_legacy_flag() {
        let path = std::env::temp_dir().join(format!(
            "discoas-weighting-mode-{}.json",
            rand::random::<u64>()
        ));
        std::fs::write(&path, r#"{"discovery_weighting":{"enabled":true}}"#).unwrap();
        let migrated = MusicSetting::load_from_path(&path).unwrap();
        assert_eq!(migrated.weighting_mode, DiscoveryWeightingMode::Traditional);
        assert!(migrated.discovery_weighting.enabled);
        std::fs::remove_file(&path).unwrap();

        let mut ranked = MusicSetting::default();
        ranked.weighting_mode = DiscoveryWeightingMode::Ranked;
        ranked.discovery_weighting.enabled = true;
        ranked.normalize_preferences();
        assert_eq!(ranked.weighting_mode, DiscoveryWeightingMode::Ranked);
        assert!(!ranked.discovery_weighting.enabled);

        let mut legacy = MusicSetting::default();
        legacy.discovery_weighting.enabled = true;
        assert_eq!(
            legacy.weighting_mode(),
            DiscoveryWeightingMode::Traditional
        );
        legacy.normalize_preferences();
        assert_eq!(legacy.weighting_mode, DiscoveryWeightingMode::Traditional);
        assert!(legacy.discovery_weighting.enabled);

        let mut none = MusicSetting::default();
        none.normalize_preferences();
        assert_eq!(none.weighting_mode, DiscoveryWeightingMode::None);
        assert!(!none.discovery_weighting.enabled);
        let serialized = serde_json::to_value(&none).unwrap();
        assert_eq!(serialized["weighting_mode"], "none");
        assert_eq!(serialized["ranked_weighting"]["soft_band"], 20);
    }

    #[test]
    fn ranked_weighting_normalizes_bounds_and_serializes_defaults() {
        let mut invalid = RankedWeighting {
            soft_band: 20_000,
            time_cooling_strength: f64::NAN,
            time_cooling_batches: 0,
            revival_gain: 5.0,
            revival_span: 0,
            ..Default::default()
        };
        assert!(invalid.validate().is_err());
        invalid.normalize();
        assert_eq!(invalid.soft_band, MAX_HISTORY_LIMIT);
        assert_eq!(invalid.time_cooling_batches, 1);
        assert_eq!(invalid.revival_span, 1);
        assert!((invalid.time_cooling_strength - 0.85).abs() < 1e-9);
        assert_eq!(invalid.revival_gain, 2.0);
        assert!(invalid.validate().is_ok());
        let serialized = serde_json::to_value(RankedWeighting::default()).unwrap();
        assert_eq!(serialized["soft_band"], 20);
        assert_eq!(serialized["time_cooling"], false);
        assert_eq!(serialized["revival"], false);
    }
}
