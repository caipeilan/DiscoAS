import type { AppState, SourceSummary, LibraryProgress } from "../../types";
import { platforms } from "../../types";
import { Icon } from "../../Icon";
import { Cover } from "../../components/Cover";
import { PlatformTag, formatDate } from "../../components/PlatformTag";
import { t, errorText, sourceKindLabel, itemCountUnit } from "../../i18n";
import { sourceKey } from "./libraryModel";
import type { LibrarySort } from "./libraryModel";
import { OperationProgress } from "./OperationProgress";
import { Select } from "../../components/Select";
import { useCallback, useLayoutEffect, useMemo, useRef, useState, type PointerEvent } from "react";
import { useListMotion } from "../../hooks/useListMotion";
import { Reveal } from "../../components/Motion";

export function LibraryView({ state, busy, startup, query, setQuery, filter, setFilter, sort, setSort, filtered, selected, toggleSelected, selectVisible, updateSelected, removeSelected, editRemark, progress, cancelling, cancelOperation, operationSummary, importDialogOpen, openImport, confirmRemove, migrate, enablePlaylist, starPlaylist, movePlaylist, updatePlaylist, importSample, discover }: {
  state: AppState;
  busy: string;
  startup: boolean;
  query: string;
  setQuery: (value: string) => void;
  filter: string;
  setFilter: (value: string) => void;
  sort: LibrarySort;
  setSort: (value: LibrarySort) => void;
  selected: Set<string>;
  toggleSelected: (entry: SourceSummary) => void;
  selectVisible: () => void;
  updateSelected: () => Promise<unknown>;
  removeSelected: () => void;
  editRemark: (entry: SourceSummary) => void;
  progress: LibraryProgress | null;
  cancelling: boolean;
  cancelOperation: () => void;
  operationSummary: string;
  importDialogOpen: boolean;
  filtered: SourceSummary[];
  openImport: () => void;
  confirmRemove: (entry: SourceSummary) => void;
  migrate: () => Promise<void>;
  enablePlaylist: (entry: SourceSummary) => Promise<unknown>;
  starPlaylist: (entry: SourceSummary) => Promise<unknown>;
  movePlaylist: (entry: SourceSummary, target: SourceSummary, after: boolean) => Promise<unknown>;
  updatePlaylist: (entry: SourceSummary) => Promise<unknown>;
  importSample: () => Promise<unknown>;
  discover?: () => void;
}) {
  const list = useRef<HTMLDivElement>(null);
  // Each row used to serialize its identity three times per render.
  const sourceKeys = useMemo(() => new Map(filtered.map((entry) => [entry, sourceKey(entry)] as const)), [filtered]);
  useListMotion(list, filtered, `${query}\n${filter}`);
  const enabledSources = state.sources.filter((p) => p.enabled);
  const enabled = enabledSources[0];
  const dragging = useRef<{ entry: SourceSummary; handle: HTMLButtonElement; pointerId: number } | null>(null);
  const [dropTarget, setDropTarget] = useState<{ key: string; after: boolean } | null>(null);
  const canReorder = sort === "added" && !busy;
  const stopDrag = useCallback(() => {
    const active = dragging.current;
    if (!active) return;
    dragging.current = null;
    setDropTarget(null);
    if (active.handle.hasPointerCapture(active.pointerId)) active.handle.releasePointerCapture(active.pointerId);
  }, []);
  useLayoutEffect(() => { stopDrag(); }, [canReorder, filtered, stopDrag]);

  // Tauri handles file drops on Windows. Pointer capture keeps playlist reordering inside the webview.
  const dropAt = (event: PointerEvent<HTMLButtonElement>, entry: SourceSummary) => {
    const { clientX, clientY } = event;
    const row = event.currentTarget.ownerDocument.elementFromPoint(clientX, clientY)?.closest<HTMLElement>(".playlist-row");
    const key = row?.dataset.motionKey;
    if (!canReorder || !row || row.parentElement !== list.current || !key || key === sourceKeys.get(entry)) return null;
    const target = filtered.find(source => sourceKeys.get(source) === key);
    if (!target || !!target.starred !== !!entry.starred) return null;
    const rect = row.getBoundingClientRect();
    return { target, key, after: clientY > rect.top + rect.height / 2 };
  };
  const moveDrag = (event: PointerEvent<HTMLButtonElement>) => {
    const active = dragging.current;
    if (active?.pointerId !== event.pointerId) return;
    const next = dropAt(event, active.entry);
    setDropTarget(current => current?.key === next?.key && current?.after === next?.after
      ? current : next && { key: next.key, after: next.after });
  };
  const finishDrag = (event: PointerEvent<HTMLButtonElement>) => {
    const active = dragging.current;
    if (active?.pointerId !== event.pointerId) return;
    const next = dropAt(event, active.entry);
    stopDrag();
    if (next) void movePlaylist(active.entry, next.target, next.after);
  };
  const cancelDrag = (event: PointerEvent<HTMLButtonElement>) => {
    if (dragging.current?.pointerId === event.pointerId) stopDrag();
  };

  const canRemoveSelection = selected.size > 0 && !state.sources.some(entry => entry.managedRecommendation && selected.has(sourceKey(entry)));
  const normalCount = state.settings.normalSongCount;
  const mysteryCount = state.settings.mysterySongsEnabled ? state.settings.mysterySongCount : 0;
  return (
    <>
      {state.startupRefreshError && (
        <p className="inline-error" role="status">
          {errorText(state.startupRefreshError)}
        </p>
      )}
      <header className="page-header">
        <div>
          <h1>{t("歌单")}</h1>
        </div>
        <button
          className="button secondary"
          disabled={!!busy || startup}
          data-onboarding="import" onClick={() => openImport()}
        >
          <Icon name="plus" />
          {t("添加歌单")}
        </button>
      </header>
      {state.legacyDataPath && state.sources.length === 0 && (
        <div className="migration-banner">
          <Icon name="import" />
          <div>
            <strong>{t("找到旧版数据")}</strong>
            <span>{t("可迁移已有歌单和发现设置。")}</span>
          </div>
          <button
            className="text-button"
            disabled={!!busy}
            onClick={migrate}
          >
            {t("选择旧版文件夹")}
            <Icon name="arrow" size={15} />
          </button>
        </div>
      )}
      {enabled && (
        <section className="active-source">
          <Cover
            url={enabled.coverUrl}
            data={enabled.coverDataUri}
            prepared
            label={enabled.title}
          />
          <div className="active-details">
            <span className="eyebrow">
              <span className="status-dot" />
              {t("当前卡池")}
            </span>
            <h2>{enabledSources.length > 1 ? t("{p0} 个歌单", { p0: enabledSources.length }) : enabled.title}</h2>
            <div className="row-meta">
              <PlatformTag id={enabled.platform} />
              <span>
                {(state.activeSongCount ?? enabled.songCount).toLocaleString()}
                {itemCountUnit(enabled.platform, true)}
              </span>
              <span>
                {normalCount} + {mysteryCount}
                {t("首 / 次")}
              </span>
            </div>
          </div>
          <button type="button" className="discover-launch" aria-label={t("开始发现")}
            title={t("开始发现 · {p0}", { p0: state.settings.discoveryShortcut || t("发现一首歌") })}
            disabled={!!busy || startup} onClick={() => discover?.()}>
            <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M6 5.6a1.1 1.1 0 0 1 1.65-.95l10.1 6.4a1.12 1.12 0 0 1 0 1.9l-10.1 6.4A1.1 1.1 0 0 1 6 18.4Z" /></svg>
          </button>
        </section>
      )}
      <div className="library-toolbar">
        <div className="search-field">
          <Icon name="search" size={17} />
          <input
            aria-label={t("搜索歌单")}
            placeholder={t("搜索名称、备注或 ID")}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>
        <Select
          label={t("筛选平台")}
          value={filter}
          onChange={setFilter}
          options={[{ value: "", label: t("全部平台") }, ...platforms.map((p) => ({ value: p.id, label: t(p.label) }))]}
        />
        <Select label={t("歌单排序")} value={sort} onChange={(value) => setSort(value as LibrarySort)} options={[
          { value: "added", label: t("手动顺序") },
          { value: "name", label: t("名称排序") },
          { value: "updated", label: t("最近更新") },
        ]} />
        <span className="library-total">
          {filtered.length}
          {t("个卡池")}
        </span>
      </div>
      {state.sources.length > 0 && <div className="library-selection">
        <label><input type="checkbox" disabled={!!busy || !filtered.length} checked={filtered.length > 0 && filtered.every((entry) => selected.has(sourceKeys.get(entry)!))} onChange={selectVisible} />{t("选择当前列表")}</label>
        <span>{t("已选择 {p0} 个卡池", { p0: selected.size })}</span>
        <div className="library-batch-actions">
          <button className="button compact secondary" disabled={!!busy || !selected.size} onClick={updateSelected}><Icon name="refresh" size={15} />{t("更新")}</button>
          <button className="button compact secondary delete-action" disabled={!!busy || !canRemoveSelection} onClick={removeSelected}><Icon name="remove" size={15} />{t("删除")}</button>
        </div>
      </div>}
      {progress && !importDialogOpen && <OperationProgress progress={progress} cancelling={cancelling} cancel={cancelOperation} summary={operationSummary} />}
        <div className="library-list" ref={list} data-empty={startup || !filtered.length || undefined}>
          {!startup && filtered.map((p, index) => (
            <article
              className={`playlist-row ${p.enabled ? "enabled-row" : ""}`}
              data-selected={selected.has(sourceKeys.get(p)!) || undefined}
              key={sourceKeys.get(p)}
              data-motion-key={sourceKeys.get(p)}
              data-onboarding-source={JSON.stringify([p.platform, p.sourceKind, p.sourceId])}
              data-drop={dropTarget?.key === sourceKeys.get(p) ? dropTarget?.after ? "after" : "before" : undefined}
            >
              {sort === "added" && <button type="button" className="icon-button source-grip"
                disabled={!canReorder} title={t("调整顺序")} aria-label={t("调整 {p0} 的顺序", { p0: p.title })}
                onPointerDown={event => {
                  if (!canReorder || event.button !== 0 || !event.isPrimary || dragging.current) return;
                  const handle = event.currentTarget;
                  handle.setPointerCapture(event.pointerId);
                  dragging.current = { entry: p, handle, pointerId: event.pointerId };
                }}
                onPointerMove={moveDrag} onPointerUp={finishDrag}
                onPointerCancel={cancelDrag} onLostPointerCapture={cancelDrag}
                onKeyDown={event => {
                  if (event.key === "Escape" && dragging.current) {
                    event.preventDefault();
                    stopDrag();
                    return;
                  }
                  if (dragging.current || (event.key !== "ArrowUp" && event.key !== "ArrowDown")) return;
                  event.preventDefault();
                  const after = event.key === "ArrowDown";
                  const target = filtered[index + (after ? 1 : -1)];
                  if (target && !!p.starred === !!target.starred) void movePlaylist(p, target, after);
                }}><Icon name="grip" size={17} /></button>}
              <input className="source-checkbox" type="checkbox" aria-label={t("选择 {p0}", { p0: p.title })} checked={selected.has(sourceKeys.get(p)!)} disabled={!!busy} onChange={() => toggleSelected(p)} />
              <Cover
                url={p.coverUrl}
                data={p.coverDataUri}
                prepared
                label={p.title}
              />
              <div className="playlist-details">
                <h3>{p.title}</h3>
                <div className="row-meta">
                  <PlatformTag id={p.platform} />
                  <span>{sourceKindLabel(p.sourceKind)}</span>
                  <span>
                    {p.songCount.toLocaleString()}
                    {itemCountUnit(p.platform)}
                  </span>
                  {p.updatedAt && <span>{formatDate(p.updatedAt)}</span>}
                </div>
                {p.remark && (
                  <p className="playlist-remark">{p.remark}</p>
                )}
                {p.cacheError && (
                  <p className="inline-error">
                    {errorText(p.cacheError)}
                  </p>
                )}
                {!!p.missingCount && <p className="inline-error" role="status">{t("{p0} 首音频文件已丢失；更新卡池可重新检查。", { p0: p.missingCount })}</p>}
              </div>
              <div className="row-actions">
                <button
                  className={`button compact ${p.enabled ? "primary" : "secondary"}`}
                  disabled={!!busy || p.enabled && enabledSources.length === 1}
                  aria-pressed={p.enabled}
                  title={p.enabled && enabledSources.length > 1 ? t("取消启用") : undefined}
                  data-onboarding="enable"
                  onClick={() =>
                    enablePlaylist(p)
                  }
                >
                  {p.enabled && <Icon name="check" size={15} />}
                  {p.enabled ? t("启用中") : t("启用")}
                </button>
                <button type="button" className="icon-button source-star" aria-pressed={!!p.starred}
                  title={t(p.starred ? "取消收藏歌单" : "收藏歌单")}
                  aria-label={t(p.starred ? "取消收藏 {p0}" : "收藏 {p0}", { p0: p.title })} disabled={!!busy}
                  onClick={() => { void starPlaylist(p); }}><Icon name="star" size={18} /></button>
                <button
                  className="icon-button"
                  aria-label={t("更新 {p0}", { p0: p.title })}
                  title={t("更新歌单")}
                  disabled={!!busy}
                  onClick={() =>
                    updatePlaylist(p)
                  }
                >
                  <Icon
                    name="refresh"
                    className={busy === sourceKey(p) ? "spin" : ""}
                  />
                </button>
                <button className="icon-button" title={t("编辑备注")} aria-label={t("编辑 {p0} 的备注", { p0: p.title })} disabled={!!busy} onClick={() => editRemark(p)}><Icon name="edit" size={17} /></button>
                {!p.managedRecommendation && <button
                  className="icon-button delete-action"
                  aria-label={t("删除 {p0}", { p0: p.title })}
                  title={t("删除歌单")}
                  disabled={!!busy}
                  onClick={() => confirmRemove(p)}
                >
                  <Icon name="remove" size={17} />
                </button>}
              </div>
            </article>
          ))}
        </div>
      <Reveal open={startup || filtered.length === 0}>{startup ? (
        <div className="empty-state">
          <Icon name="refresh" className="spin" />
          <p>{t("正在读取本地歌单…")}</p>
        </div>
      ) : state.sources.length === 0 ? (
        <div className="empty-state">
          <div className="empty-art">
            <Icon name="library" size={34} />
          </div>
          <h2>{t("试着导入一个歌单吧")}</h2>
          <button
            className="button primary"
            disabled={!!busy}
            onClick={() => openImport()}
          >
            <Icon name="plus" />
            {t("添加歌单")}
          </button>
          <button
            className="text-button"
            disabled={!!busy}
            onClick={migrate}
          >
            {t("迁移旧版数据")}
            <Icon name="arrow" size={15} />
          </button>
          <button
            className="text-button"
            disabled={!!busy}
            onClick={() =>
              importSample()
            }
          >
            {t("或者试试作者的歌单？")}
          </button>
        </div>
      ) : filtered.length === 0 ? (
        <div className="empty-state">
          <Icon name="search" size={32} />
          <h3>{t("没有匹配的歌单")}</h3>
          <button
            className="text-button"
            onClick={() => {
              setQuery("");
              setFilter("");
            }}
          >
            {t("清除筛选")}
          </button>
        </div>
      ) : null}</Reveal>
    </>
  );
}
