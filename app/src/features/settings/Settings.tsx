import { useMemo } from "react";
import type { ReactNode } from "react";
import type { AppState, Preferences, GuiSettings, DesktopPreferences } from "../../types";
import { Icon } from "../../Icon";
import { ShortcutRecorder } from "../../ShortcutRecorder";
import { SettingRow, NumberField, Toggle } from "../../components/SettingsControls";
import { Select } from "../../components/Select";
import { samePreferences, sameGuiPreferences } from "./preferences";
import { DiscoveryAppearanceSettings } from "./DiscoveryAppearanceSettings";
import { ClientDesktopSettings } from "./ClientDesktopSettings";
import { AppearanceSettings } from "./AppearanceSettings";
import { t, errorText } from "../../i18n";
import { WeightingSettings } from "./WeightingSettings";
import { SpotifySettings } from "./SpotifySettings";
import { BrowserSettings } from "./BrowserSettings";
import { KeyboardSettings } from "./KeyboardSettings";
import { HandPlayShortcuts } from "./HandPlayShortcuts";
import { HandSettings } from "./HandSettings";
import { RenderingSettings } from "./RenderingSettings";
import { CacheSettings } from "./CacheSettings";
import { Reveal } from "../../components/Motion";
import "./settingsDiscovery.css";
import "./settingsLayout.css";
import { InlineFeedback } from "../../components/InlineFeedback";
import { settingsSections } from "./settingsNavigation";
import type { SettingsCategory, SettingsSectionId } from "./settingsNavigation";

function SettingsPanel({ id, category, children }: {
  id: SettingsSectionId; category: SettingsCategory; children: ReactNode;
}) {
  return <div className="settings-panel" id={`settings-${id}`} hidden={settingsSections[id] !== category}>{children}</div>;
}

export function Settings({
  state,
  draft,
  setDraft,
  guiDraft,
  setGuiDraft,
  desktopDraft,
  setDesktopDraft,
  busy,
  save,
  migrate,
  chooseMysteryCover,
  openDataFolder,
  openLogFolder, discard, saveError = "", clearSaveError, category, selectCategory, restartOnboarding,
}: {
  state: AppState;
  draft: Preferences;
  setDraft: React.Dispatch<React.SetStateAction<Preferences>>;
  guiDraft: GuiSettings;
  setGuiDraft: React.Dispatch<React.SetStateAction<GuiSettings>>;
  desktopDraft: DesktopPreferences;
  setDesktopDraft: React.Dispatch<React.SetStateAction<DesktopPreferences>>;
  busy: string;
  save: (
    settings: Preferences,
    gui: GuiSettings,
    desktop: DesktopPreferences,
  ) => Promise<unknown>;
  migrate: () => Promise<void>;
  chooseMysteryCover: () => Promise<void>;
  openDataFolder: () => void;
  openLogFolder: () => void;
  restartOnboarding: () => void;
  discard: () => void;
  saveError?: string;
  clearSaveError?: () => void;
  category: SettingsCategory;
  selectCategory: (category: SettingsCategory) => void;
}) {
  const panel = (id: SettingsSectionId, children: ReactNode) => <SettingsPanel id={id} category={category}>{children}</SettingsPanel>;
  const set = <K extends keyof Preferences>(key: K, value: Preferences[K]) =>
    setDraft((previous) => ({ ...previous, [key]: value }));
  const dirty = useMemo(
    () =>
      !samePreferences(draft, state.settings) ||
      !sameGuiPreferences(guiDraft, state.guiSettings) ||
      JSON.stringify(desktopDraft) !== JSON.stringify(state.desktopSettings),
    [draft, guiDraft, desktopDraft, state.settings, state.guiSettings, state.desktopSettings],
  );
  const appearanceDirty = useMemo(
    () => !sameGuiPreferences(guiDraft, state.guiSettings),
    [guiDraft, state.guiSettings],
  );
  const enabledSources = state.sources.filter((entry) => entry.enabled);
  const total =
    draft.normalSongCount +
    (draft.mysterySongsEnabled ? draft.mysterySongCount : 0);
  const invalidCount = draft.normalSongCount < 1 || total > 15;
  return (
    <>
      <header className="page-header settings-topbar">
        <div>
          <h1>{t("设置")}</h1>
          <p className="settings-save-status" role="status">{dirty ? t("有未保存的更改") : t("所有更改已保存")}</p>
        </div>
        <div className="settings-save-actions">
          {dirty && <button type="button" className="button secondary" disabled={!!busy} onClick={discard}>{t("放弃更改")}</button>}
          <button
            className="button primary"
            disabled={!!busy || !dirty || invalidCount}
            onClick={() => save(draft, guiDraft, desktopDraft)}
          >
            <Icon name={busy === "settings" ? "refresh" : "check"} className={busy === "settings" ? "spin" : ""} />
            {busy === "settings" ? t("保存中") : t("保存设置")}
          </button>
        </div>
      </header>
      <InlineFeedback message={saveError} retry={() => { void save(draft, guiDraft, desktopDraft); }} busy={!!busy || invalidCount} dismiss={clearSaveError} />
      {invalidCount && <div className="settings-validation" role="alert"><span>{t("普通与神秘歌曲合计不能超过 15 首，请调整数量。")}</span><button type="button" className="text-button" onClick={() => selectCategory("discovery")}>{t("查看发现设置")}</button></div>}
      <div className="settings-content">
        <fieldset className="settings-fields" disabled={!!busy}>
        {panel("appearance", <>
        <AppearanceSettings gui={guiDraft} setGui={setGuiDraft} />
        </>)}
        {panel("rendering", <>
        <RenderingSettings value={desktopDraft.renderingMode} onChange={renderingMode => setDesktopDraft(current => ({ ...current, renderingMode }))} />
        </>)}
        {panel("cache", <CacheSettings value={desktopDraft} saved={state.desktopSettings} onChange={setDesktopDraft} />)}
        {panel("discovery", <>
        <section className="settings-section">
          <h2>{t("发现偏好")}</h2>
          <SettingRow
            title={t("普通歌曲数量")}
            description={t("普通歌曲与神秘歌曲数量合计最多15首")}
          >
            <NumberField
              label={t("普通歌曲数量")}
              value={draft.normalSongCount}
              min={1}
              max={15}
              onChange={(v) => set("normalSongCount", v)}
            />
          </SettingRow>
          <SettingRow
            title={t("神秘歌曲")}
            description={t("启用后，每次发现皆会出现一个隐藏歌曲信息的选项")}
          >
            <Toggle
              label={t("包含神秘歌曲")}
              value={draft.mysterySongsEnabled}
              onChange={(v) => set("mysterySongsEnabled", v)}
            />
          </SettingRow>
          <Reveal open={draft.mysterySongsEnabled}>
            <SettingRow
              title={t("神秘歌曲数量")}
            >
              <NumberField
                label={t("神秘歌曲数量")}
                value={draft.mysterySongCount}
                min={0}
                max={14}
                onChange={(v) => set("mysterySongCount", v)}
              />
            </SettingRow>
          </Reveal>
          {invalidCount && (
            <p className="inline-error padded-error">
              {t("普通与神秘歌曲合计不能超过 15 首，请调整数量。")}
            </p>
          )}
          <SettingRow
            title={t("取消后换一批")}
            description={t("即未选择歌曲并退出后不保留已有选项")}
          >
            <Toggle
              label={t("取消后换一批")}
              value={draft.refreshOnCancel}
              onChange={(v) => set("refreshOnCancel", v)}
            />
          </SettingRow>
          <SettingRow
            title={t("预加载批数")}
            description={t("提前加载下一批歌曲信息以加快画面加载，0表示关闭")}
          >
            <NumberField
              label={t("预加载批数")}
              value={draft.preloadBatchCount}
              min={0}
              max={39}
              onChange={(v) => set("preloadBatchCount", v)}
              suffix={t("批")}
            />
          </SettingRow>
          <SettingRow title={t("预加载批次间去重")}>
            <Toggle label={t("预加载批次间去重")} value={draft.deduplicatePreloadedBatches}
              onChange={(value) => set("deduplicatePreloadedBatches", value)} />
          </SettingRow>
          <SettingRow title={t("每次发现替换数")}>
            <NumberField label={t("每次发现替换数")} value={draft.replacementLimit} min={0} max={100}
              suffix={t("次")} onChange={(value) => set("replacementLimit", value)} />
          </SettingRow>
          <SettingRow title={t("收牌后保留发现界面")} description={t("手牌模式下，收牌后继续显示其余发现歌曲。") }>
            <Toggle label={t("收牌后保留发现界面")} value={draft.hand.keepDiscoveryOpen}
              onChange={(value) => set("hand", { ...draft.hand, keepDiscoveryOpen: value })} />
          </SettingRow>
        </section>
        </>)}
        {panel("discoveryAppearance", <DiscoveryAppearanceSettings gui={guiDraft} setGui={setGuiDraft}
          monitor={desktopDraft.overlayMonitor}
          onMonitorChange={(overlayMonitor) => setDesktopDraft(current => ({ ...current, overlayMonitor }))} />)}
        {panel("exclusion", <>
        <section className="settings-section">
          <h2>{t("排除偏好")}</h2>
          <SettingRow title={t("近期歌曲排除")} description={t("按平台与歌曲排除，切换同平台歌单后仍生效，排除数量超上限后最早被记录的歌曲会被释放")}>
            <Select
              label={t("近期歌曲排除")}
              value={draft.recentExclusionMode}
              onChange={(value) => set("recentExclusionMode", value as Preferences["recentExclusionMode"])}
              options={[
                { value: "off", label: t("不排除") },
                { value: "selected", label: t("排除已选择歌曲") },
                { value: "discovered", label: t("排除全部入选歌曲") },
              ]}
            />
          </SettingRow>
          <SettingRow title={t("排除上限")} description={t("最高10000首，仅排除实际展示的歌曲，不排除平台自动播放的曲目")}>
            <NumberField label={t("排除上限")} value={draft.recentExclusionLimit} min={0} max={10000} onChange={(value) => set("recentExclusionLimit", value)} />
          </SettingRow>
        </section>
        </>)}
        {panel("weighting", <>
        <WeightingSettings mode={draft.weightingMode} traditional={draft.discoveryWeighting} ranked={draft.rankedWeighting}
          onChange={(patch) => setDraft((current) => ({ ...current, ...patch }))}
          songCount={state.activeSongCount ?? enabledSources[0]?.songCount ?? 0}
          sourceIdentity={JSON.stringify(enabledSources.map(entry => JSON.stringify([entry.platform, entry.sourceKind, entry.sourceId])).sort())}
          drawCount={total} />
        </>)}
        {panel("cover", <section className="settings-section"><h2>{t("神秘歌曲封面")}</h2>
          <SettingRow title={t("神秘歌曲封面")} description={t("留空使用默认问号")}>
            <div className="cover-setting">
              <input
                value={draft.mysteryCover}
                aria-label={t("神秘歌曲封面")}
                onChange={(e) => set("mysteryCover", e.target.value)}
                placeholder={t("图片链接或本地图片路径")}
              />
            <button
              className="button secondary"
              onClick={chooseMysteryCover}
            >
              <Icon name="folder" />
              {t("选择图片")}
            </button>
            </div>
          </SettingRow>
        </section>)}
        {panel("hand", <>
        <HandSettings settings={draft} gui={guiDraft} onCoverScaleChange={playbackCoverScale => setGuiDraft(old => ({ ...old, playbackCoverScale }))} onChange={(value) => set("hand", value)} onDiscoveryChange={(value) => set("handDiscovery", value)} />
        </>)}
        {panel("window", <>
        <section className="settings-section">
          <h2>{t("窗口与播放")}</h2>
          <SettingRow title={t("切歌时暂停当前播放")}><Toggle label={t("切歌时暂停当前播放")} value={desktopDraft.pauseBeforePlayback}
            onChange={pauseBeforePlayback => setDesktopDraft(current => ({ ...current, pauseBeforePlayback }))} /></SettingRow>
          <Reveal open={desktopDraft.clientWindowMode === "temporary"}>
            <SettingRow
              className="client-wait-row"
              title={t("临时隐藏时长")}
              description={t("临时隐藏结束后会把客户端最小化；原本隐藏的保持隐藏；长期隐藏不会自动恢复")}
            >
              <NumberField
                decimal
                label={t("临时隐藏时长")}
                value={desktopDraft.temporaryHideSeconds}
                min={0}
                max={30}
                suffix={t("秒")}
                onChange={(value) => setDesktopDraft((current) => ({ ...current, temporaryHideSeconds: value }))}
              />
            </SettingRow>
          </Reveal>
          <ClientDesktopSettings
            mode={desktopDraft.clientWindowMode}
            onChange={(clientWindowMode) => setDesktopDraft((current) => ({ ...current, clientWindowMode }))}
            separateDesktop={desktopDraft.clientSeparateDesktop}
            onSeparateDesktopChange={(clientSeparateDesktop) => setDesktopDraft((current) => ({ ...current, clientSeparateDesktop }))}
          />
        </section>
        </>)}
        {panel("spotify", <>
        <SpotifySettings settings={desktopDraft} setSettings={setDesktopDraft} />
        </>)}
        {panel("browser", <>
        <BrowserSettings settings={desktopDraft} setSettings={setDesktopDraft} />
        </>)}
        {panel("keyboard", <>
        <section className="settings-section">
          <h2>{t("全局快捷键")}</h2>
          <SettingRow
            title={t("全局快捷键")}
            description={t("在其他应用中也能唤出发现窗口，留空可关闭。")}
          >
            <ShortcutRecorder
              value={draft.discoveryShortcut}
              onChange={(value) => set("discoveryShortcut", value)}
            />
          </SettingRow>
          {state.shortcutError && (
            <p className="inline-error padded-error">
              {errorText(state.shortcutError)}
            </p>
          )}
        </section>
        <HandPlayShortcuts value={draft.hand} discoveryEnabled={draft.handDiscovery.enabled} onChange={(value) => set("hand", value)} />
        <KeyboardSettings value={draft.discoveryKeybindings} globalShortcut={draft.discoveryShortcut} onChange={(value) => set("discoveryKeybindings", value)} disabled={!!busy} />
        </>)}
        {panel("startup", <>
        <section className="settings-section">
          <h2>{t("启动与后台运行")}</h2>
          <SettingRow
            title={t("开机自启动")}
          >
            <Toggle
              label={t("开机自启动")}
              value={desktopDraft.launchAtLogin}
              onChange={(value) =>
                setDesktopDraft((s) => ({ ...s, launchAtLogin: value }))
              }
            />
          </SettingRow>
          <SettingRow
            title={t("仅托盘启动")}
          >
            <Toggle
              label={t("仅托盘启动")}
              value={desktopDraft.startHidden}
              onChange={(value) =>
                setDesktopDraft((s) => ({ ...s, startHidden: value }))
              }
            />
          </SettingRow>
          <SettingRow
            title={t("启动更新歌单")}
          >
            <Toggle
              label={t("启动更新歌单")}
              value={desktopDraft.updateOnStartup}
              onChange={(value) =>
                setDesktopDraft((s) => ({ ...s, updateOnStartup: value }))
              }
            />
          </SettingRow>
        </section>
        </>)}
        {panel("onboarding", <section className="settings-section"><h2>{t("使用引导")}</h2>
          <SettingRow title={t("使用引导")}><button type="button" className="button secondary" disabled={!!busy} onClick={restartOnboarding}>{busy === "onboarding" ? t("准备中") : t("重新开始引导")}</button></SettingRow>
        </section>)}
        {panel("data", <>
        <section className="settings-section">
          <h2>{t("本地数据")}</h2>
          <SettingRow
            title={t("迁移旧版数据")}
          >
            <button
              className="button secondary"
              disabled={!!busy}
              onClick={migrate}
            >
              <Icon name="import" />
              {busy === "migrate" ? t("迁移中") : t("选择旧版文件夹")}
            </button>
          </SettingRow>
          <SettingRow
            title={t("数据文件夹")}
          >
            <button
              className="button secondary"
              onClick={openDataFolder}
            >
              <Icon name="folder" />
              {t("打开")}
            </button>
          </SettingRow>
          <SettingRow
            title={t("错误日志")}
          >
            <button
              className="button secondary"
              onClick={openLogFolder}
            >
              <Icon name="folder" />
              {t("打开日志目录")}
            </button>
          </SettingRow>
        </section>
        </>)}
        </fieldset>
      </div>
      {dirty && (
        <p className="unsaved-note">
          {appearanceDirty ? t("外观更改已应用于当前窗口。保存后同步到其他窗口。") : t("更改尚未保存。点击“保存设置”后生效。")}
        </p>
      )}
    </>
  );
}
