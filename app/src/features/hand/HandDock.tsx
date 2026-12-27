import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type RefObject } from "react";
import type { HandRect, DiscoveryState, HandSettings } from "../../types";
import { appLogo } from "../../assets";
import { Icon } from "../../Icon";
import { t, errorText } from "../../i18n";
import { getClientHideEnabled, onDesktopEvent, showLocalClient } from "../../services/desktop";
import { dockControlLayout, dockPanelGap, dockPlaybackSide, dockPlaylistRect, skillTipRect, floatingDockRect, settleDockPoint, type DockPoint, type DockDirection } from "./floatingDock";
import { useAutoHandControl } from "./useAutoHandControl";
import { HandPlayback, HandPlaybackControls } from "./HandPlayback";
import type { MediaController } from "./useMediaSession";
import { call } from "../../services/desktop";
import { DockPlaylistPicker, playlistPickerId } from "./DockPlaylistPicker";
import type { ComponentProps } from "react";
import "./handControls.css";
import scrawl from "./skills/scrawl.svg";
import stoke from "./skills/stoke.svg";
import "./skills/skills.css";

const handSkills = [
  { id: "scrawl", icon: scrawl, title: "潦草急就", effect: "进行多次发现，直至手牌数量达到上限" },
  { id: "stoke", icon: stoke, title: "添柴", effect: "移除所有手牌，将等量的随机手牌置入手牌" },
] as const;
type Skill = typeof handSkills[number];

interface Props {
  element: RefObject<HTMLDivElement | null>;
  point: DockPoint; areas: HandRect[]; expanded: boolean; preview: boolean;
  diameter: number; count: number; capacity: number; busy: boolean; confirm: boolean;
  toCanvas: (x: number, y: number) => DockPoint;
  beginDrag: () => Promise<unknown>;
  nativeDrag?: (cursor: DockPoint) => Promise<DockPoint>;
  motion?: RefObject<((point: DockPoint) => void) | null>;
  dragging: (value: boolean) => void;
  move: (point: DockPoint) => void;
  toggle: () => void; clear: () => void;
  message?: string;
  handEnabled?: boolean; discovery?: DiscoveryState | null; refresh?: () => void;
  createCards?: boolean;
  skills?: Pick<HandSettings, "scrawl" | "stoke">; generation?: number;
  onWidthChange?: (width: number) => void;
  media?: MediaController;
  coverScale?: number;
  mysteryCover?: string;
  autoControl?: ReturnType<typeof useAutoHandControl>;
  playlistPicker?: Pick<ComponentProps<typeof DockPlaylistPicker>, "load" | "apply">;
}

export function HandDock({ element, point, areas, expanded, preview, diameter, count, capacity, busy, confirm,
  toCanvas, beginDrag, nativeDrag, motion, dragging, move, toggle, clear, message, handEnabled = true, discovery, refresh, onWidthChange, createCards = false, skills, generation, media, autoControl, coverScale = 1, mysteryCover = "", playlistPicker }: Props) {
  const liveAuto = useAutoHandControl(!autoControl), auto = autoControl ?? liveAuto;
  const player = useRef<HTMLDivElement>(null);
  const rail = useRef<HTMLDivElement>(null);
  const hasRail = !!media && !preview;
  const [railHeight, setRailHeight] = useState(diameter * 3);
  const [moving, setMoving] = useState(false);
  const gesture = useRef<{ pointerId: number; x: number; y: number; dx: number; dy: number;
    origin: DockPoint; started: boolean; native?: boolean } | null>(null);
  const animationFrame = useRef(0);
  const nativePosition = useRef<DockPoint | null>(null);
  const content = useRef<HTMLDivElement>(null);
  const [expandedWidth, setExpandedWidth] = useState(diameter);
  const [hideClientEnabled, setHideClientEnabled] = useState(false);
  const [clientBusy, setClientBusy] = useState(false);
  const [actionError, setActionError] = useState("");
  const [hover, setHover] = useState<{ skill: Skill; center: number } | null>(null);
  const hoverSkill = hover?.skill;
  const showTip = (skill: Skill, button: HTMLButtonElement) => {
    const rect = button.getBoundingClientRect();
    setHover({ skill, center: toCanvas(rect.left + rect.width / 2, rect.top).x });
  };
  const [pendingSkill, setPendingSkill] = useState<Skill | null>(null);
  const [skillError, setSkillError] = useState("");
  const activeSkills = handEnabled && !preview ? handSkills.filter(s => skills?.[s.id]) : [];
  useEffect(() => {
    if (!skillError) return;
    const timer = setTimeout(() => setSkillError(""), 3500);
    return () => clearTimeout(timer);
  }, [skillError]);
  useEffect(() => { if (!expanded || moving) setHover(null); }, [expanded, moving]);
  const runSkill = async (skill: Skill) => {
    setSkillError(""); setPendingSkill(skill);
    try { await call("use_hand_skill", { skill: skill.id, generation }); }
    catch (e) { setSkillError(errorText(e)); }
    finally { setPendingSkill(null); }
  };
  const [pickerOpen, setPickerOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const closePicker = () => { setPickerOpen(false); trigger.current?.focus(); };
  useEffect(() => { if (!expanded || moving) setPickerOpen(false); }, [expanded, moving]);
  useEffect(() => {
    if (!pickerOpen) return;
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Element && !event.target.closest(`#${playlistPickerId}, [aria-controls="${playlistPickerId}"]`)) setPickerOpen(false);
    };
    document.addEventListener("pointerdown", dismiss);
    return () => document.removeEventListener("pointerdown", dismiss);
  }, [pickerOpen]);

  useEffect(() => {
    let cancelled = false;
    let stop: (() => void) | undefined;
    const refresh = () => {
      void getClientHideEnabled()
        .then((enabled) => { if (!cancelled) setHideClientEnabled(enabled); })
        .catch(() => { if (!cancelled) setHideClientEnabled(false); });
    };
    void refresh();
    void onDesktopEvent("desktop-changed", refresh).then((unsubscribe) => {
      stop = unsubscribe;
      if (cancelled) unsubscribe();
    });
    return () => {
      cancelled = true;
      stop?.();
    };
  }, []);

  const revealClient = async () => {
    if (clientBusy) return;
    setClientBusy(true);
    try {
      await showLocalClient();
    } catch {
      // The settings panel owns detailed feedback; this is a one-click shortcut.
    } finally {
      setClientBusy(false);
    }
  };

  useLayoutEffect(() => {
    const node = content.current;
    const controls = rail.current;
    if (!node) return;
    const measure = () => {
      const width = Math.ceil(diameter + node.scrollWidth);
      setExpandedWidth(width);
      onWidthChange?.(hasRail ? Math.max(width, diameter * 6) + diameter + dockPanelGap(diameter) : width);
      if (controls) setRailHeight(controls.scrollHeight + controls.offsetHeight - controls.clientHeight);
    };
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    if (controls) observer.observe(controls);
    measure();
    return () => observer.disconnect();
  }, [diameter, hasRail, onWidthChange]);
  const wantedDirection = floatingDockRect(nativePosition.current ?? point, expanded || preview, diameter, areas, undefined, expandedWidth).direction;
  const [appearance, setAppearance] = useState({ direction: wantedDirection, folding: false });
  const appearanceRef = useRef(appearance);
  const desiredDirection = useRef(wantedDirection);
  const held = gesture.current;
  const displayPoint = held?.native ? nativePosition.current ?? point : held?.started ? { x: held.origin.x + held.dx, y: held.origin.y + held.dy } : point;
  const pillExpanded = (expanded || preview) && !appearance.folding;
  const wantedSide = dockPlaybackSide(displayPoint, areas);
  const [placement, setPlacement] = useState({ side: wantedSide, folding: false });
  const railOpen = pillExpanded && !placement.folding;
  const desiredSide = useRef(wantedSide), placementRef = useRef(placement);
  placementRef.current = placement;
  const requestSide = (side: typeof wantedSide) => {
    desiredSide.current = side;
    const view = placementRef.current;
    if (view.folding || view.side === side) return;
    const next = !pillExpanded || window.matchMedia("(prefers-reduced-motion: reduce)").matches
      ? { side, folding: false } : { ...view, folding: true };
    placementRef.current = next; setPlacement(next);
  };
  const finishPlacement = () => {
    if (placementRef.current.folding) {
      const next = { side: desiredSide.current, folding: false };
      placementRef.current = next; setPlacement(next);
    }
  };
  useLayoutEffect(() => { requestSide(wantedSide); }, [wantedSide, pillExpanded]);
  useEffect(() => {
    if (!placement.folding) return;
    const timer = setTimeout(finishPlacement, 170);
    return () => clearTimeout(timer);
  }, [placement.folding]);
  const layoutOptions = { direction: appearance.direction, side: placement.side, expanded: pillExpanded,
    width: expandedWidth, coverScale, railHeight: hasRail ? railHeight : 0 };
  const { dock: geometry, player: playerRect, rail: railRect } = dockControlLayout(displayPoint, diameter, areas, layoutOptions);
  const picker = playlistPicker && !preview && pillExpanded && !moving
    ? dockPlaylistRect(displayPoint, diameter, areas, geometry, hasRail ? playerRect : undefined, hasRail ? railRect : undefined) : null;
  const latest = useRef({ point, areas, expanded: expanded || preview, diameter, toCanvas, layoutOptions });
  latest.current = { point, areas, expanded: expanded || preview, diameter, toCanvas, layoutOptions };
  const show = (next: typeof appearance) => { appearanceRef.current = next; setAppearance(next); };
  const finishFold = () => {
    if (appearanceRef.current.folding && element.current && element.current.offsetWidth <= latest.current.diameter + 1) {
      show({ direction: desiredDirection.current, folding: false });
    }
  };
  const requestDirection = (direction: DockDirection) => {
    desiredDirection.current = direction;
    const view = appearanceRef.current;
    // While shrinking, keep following the pointer and use its latest side at the circle.
    if (view.folding || view.direction === direction) return;
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches ||
      !element.current || element.current.offsetWidth <= latest.current.diameter + 1) {
      show({ direction, folding: false });
    } else show({ ...view, folding: true });
  };
  const paintPoint = (position: DockPoint) => {
    const node = element.current;
    if (!node) return;
    if (gesture.current?.native) nativePosition.current = position;
    const state = latest.current;
    requestDirection(floatingDockRect(position, state.expanded, state.diameter, state.areas).direction);
    requestSide(dockPlaybackSide(position, state.areas));
    const view = appearanceRef.current;
    const { dock: rect, player: playerRect, rail: railRect } = dockControlLayout(position, state.diameter, state.areas, {
      ...state.layoutOptions, direction: view.direction, side: placementRef.current.side, expanded: state.expanded && !view.folding,
    });
    node.style.setProperty("--dock-x", `${position.x - state.diameter / 2}px`);
    node.style.setProperty("--dock-y", `${rect.top}px`);
    node.style.setProperty("--dock-width", `${rect.width}px`);
    player.current?.style.setProperty("--player-x", `${playerRect.left}px`);
    player.current?.style.setProperty("--player-y", `${playerRect.top}px`);
    if (player.current) player.current.style.width = `${playerRect.width}px`;
    rail.current?.style.setProperty("--rail-x", `${railRect.left}px`);
    rail.current?.style.setProperty("--rail-y", `${railRect.top}px`);
    if (rail.current) rail.current.style.maxHeight = `${railRect.maxHeight}px`;
    for (const [edge, touching] of Object.entries(rect.edges)) {
      node.toggleAttribute(`data-edge-${edge}`, touching);
    }
  };
  if (motion) motion.current = paintPoint;
  const paint = () => {
    animationFrame.current = 0;
    const held = gesture.current;
    if (held?.started) paintPoint({ x: held.origin.x + held.dx, y: held.origin.y + held.dy });
  };
  useLayoutEffect(() => {
    if (!gesture.current?.started || gesture.current.native) requestDirection(wantedDirection);
  }, [wantedDirection, expanded, preview, diameter]);
  useLayoutEffect(() => {
    const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
    const changed = () => { if (motion.matches) finishFold(); };
    motion.addEventListener("change", changed);
    return () => { cancelAnimationFrame(animationFrame.current); motion.removeEventListener("change", changed); };
  }, []);
  const finish = (cancelled = false, nativePoint?: DockPoint) => {
    const held = gesture.current;
    if (!held) return;
    gesture.current = null;
    nativePosition.current = null;
    cancelAnimationFrame(animationFrame.current); animationFrame.current = 0;
    if (held.started) {
      const next = cancelled ? latest.current.point : settleDockPoint(nativePoint ?? { x: held.origin.x + held.dx, y: held.origin.y + held.dy }, latest.current.diameter, latest.current.areas);
      requestDirection(floatingDockRect(next, latest.current.expanded, latest.current.diameter, latest.current.areas).direction);
      move(next); dragging(false);
    } else if (!cancelled) toggle();
    setMoving(false);
  };
  const playlistToggle = !preview && playlistPicker && <button type="button" className="hand-show-client hand-playlist-toggle" ref={trigger}
    aria-label={t("切换歌单")} title={t("切换歌单")} aria-haspopup="dialog" aria-expanded={pickerOpen}
    aria-controls={playlistPickerId} disabled={busy || auto.state.busy} onClick={() => setPickerOpen(open => !open)}>
    <Icon name="checklist" size={16} />
  </button>;
  const clearHand = !preview && handEnabled && <button type="button" className={`hand-clear${confirm ? " hand-clear-confirm" : ""}`} disabled={!count || busy}
    aria-label={confirm ? t("确认清空") : t("清空手牌")} onClick={clear}><Icon name={confirm ? "check" : "remove"} size={16} /></button>;
  const tip = pillExpanded && !moving && (skillError || (hoverSkill && activeSkills.includes(hoverSkill)))
    ? skillTipRect(displayPoint, diameter, areas, geometry, hover?.center ?? geometry.left + geometry.width / 2) : null;
  const pickerPosition = picker ? { left: picker.left, top: picker.top, width: picker.width,
    translate: picker.upwards ? "0 -100%" : "none" } : undefined;
  return <><div ref={element} data-hand-hit data-direction={geometry.direction} data-dock-expanded={expanded || preview} data-has-rail={hasRail || undefined}
    data-folding={appearance.folding || undefined}
    data-edge-left={geometry.edges.left || undefined} data-edge-right={geometry.edges.right || undefined}
    data-edge-top={geometry.edges.top || undefined} data-edge-bottom={geometry.edges.bottom || undefined}
    className={`hand-toolbar hand-dock${moving ? " hand-dock-dragging" : ""}`}
    style={{ "--dock-x": `${displayPoint.x - diameter / 2}px`, "--dock-y": `${geometry.top}px`, "--dock-width": `${geometry.width}px`,
      "--dock-diameter": `${diameter}px` } as CSSProperties}
    onTransitionEnd={(event) => { if (event.target === event.currentTarget && event.propertyName === "width") finishFold(); }}>
    <button className="hand-dock-logo" data-hand-close={preview || undefined} data-hand-toggle
      aria-expanded={preview ? undefined : expanded} aria-label={preview ? t("退出预览") : expanded ? t("收纳手牌") : t("展开手牌")}
      onClick={(event) => { if (preview || event.detail === 0) toggle(); }}
      onPointerDown={(event) => {
        if (event.button !== 0 || preview) return;
        event.preventDefault();
        const bounds = event.currentTarget.getBoundingClientRect();
        const origin = toCanvas(bounds.left + bounds.width / 2, bounds.top + bounds.height / 2);
        const cursor = toCanvas(event.clientX, event.clientY);
        gesture.current = { pointerId: event.pointerId, x: cursor.x, y: cursor.y, dx: 0, dy: 0,
          origin, started: false };
        event.currentTarget.setPointerCapture(event.pointerId);
      }} onPointerMove={(event) => {
        const held = gesture.current;
        if (!held || held.native || held.pointerId !== event.pointerId) return;
        const cursor = latest.current.toCanvas(event.clientX, event.clientY);
        held.dx = cursor.x - held.x; held.dy = cursor.y - held.y;
        if (!held.started && Math.hypot(held.dx, held.dy) > 5) {
          held.started = true; setMoving(true); dragging(true);
          if (nativeDrag) {
            held.native = true;
            void nativeDrag({ x: held.x, y: held.y }).then((point) => { if (gesture.current === held) finish(false, point); })
              .catch(() => { if (gesture.current === held) finish(true); });
            return;
          }
          void beginDrag().catch(() => { if (gesture.current === held) finish(true); });
        }
        if (held.started && !animationFrame.current) animationFrame.current = requestAnimationFrame(paint);
      }} onPointerUp={(event) => {
        if (gesture.current?.pointerId !== event.pointerId || gesture.current.native) return;
        finish();
        if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId);
      }} onPointerCancel={() => { if (!gesture.current?.native) finish(true); }} onLostPointerCapture={() => { if (!gesture.current?.native) finish(true); }}>
      <img src={appLogo} draggable={false} alt="" />
    </button>
    <div ref={content} className="hand-dock-actions" aria-hidden={!pillExpanded} inert={!pillExpanded}>
      {message || actionError ? <span className="hand-dock-count hand-dock-error" role="alert" title={message || actionError}>{message || actionError}</span> : <>
        {discovery && <div className="hand-discovery-controls"><button className="hand-refresh" aria-label={t("刷新迷你发现")} disabled={busy} onClick={refresh}><Icon name="refresh" size={16} /></button>
          <span>{t("卡池 {p0}", { p0: discovery.remainingSongs })}</span>
          {discovery.replacementEnabled && <span>{t("替换 {p0}", { p0: discovery.replacementsRemaining })}</span>}
        </div>}
        {handEnabled && <span className="hand-dock-count">{t("手牌 {p0}／{p1}", { p0: count, p1: capacity })}</span>}
      </>}
      {activeSkills.length > 0 && <div className="hand-skills">
        {activeSkills.map(skill => {
          const disabled = busy || auto.state.busy || !!pendingSkill ||
            (skill.id === "scrawl" ? count >= capacity : !count);
          return <button key={skill.id} type="button" aria-label={t(skill.title)} aria-disabled={disabled}
            aria-busy={pendingSkill === skill} onPointerEnter={e => showTip(skill, e.currentTarget)}
            onPointerLeave={() => setHover(null)} onFocus={e => showTip(skill, e.currentTarget)}
            onBlur={() => setHover(null)} onMouseDown={e => e.preventDefault()}
            onClick={() => { if (!disabled) void runSkill(skill); }}>
            <img src={skill.icon} alt="" draggable={false} />
          </button>;
        })}
      </div>}
      {preview ? <button className="hand-clear" aria-label={t("退出预览")} data-hand-close onClick={toggle}><Icon name="close" size={16} /></button>
        : null}
      {!preview && handEnabled && auto.state.configured && <button type="button" className="hand-show-client hand-auto-toggle" aria-pressed={!!auto.state.active}
        title={t(auto.state.active ? "自动打出已开启，点击临时关闭" : "自动打出已临时关闭，点击恢复")}
        aria-label={t(auto.state.active ? "自动打出已开启，点击临时关闭" : "自动打出已临时关闭，点击恢复")}
        disabled={auto.pending} onClick={() => { setActionError(""); void auto.toggle().catch(error => setActionError(errorText(error))); }}>AUTO</button>}
      {!preview && hideClientEnabled && <button type="button" className="hand-show-client" disabled={clientBusy}
        aria-label={clientBusy ? t("显示中") : t("显示客户端")} onClick={() => { void revealClient(); }}>
        {clientBusy ? t("显示中") : t("显示客户端")}
      </button>}
      {!preview && handEnabled && createCards && <button type="button" className="hand-show-client" disabled={busy || auto.state.busy}
        onClick={() => { setActionError(""); void call("open_create_hand").catch(error => setActionError(errorText(error))); }}>{t("创建手牌")}</button>}
      {!hasRail && playlistToggle}
      {!hasRail && clearHand}
    </div>
  </div>
    {hasRail && media && <HandPlayback element={player} media={media} mysteryCover={mysteryCover}
      open={pillExpanded} side={placement.side} folding={placement.folding} finishFold={finishPlacement}
      style={{ "--player-x": `${playerRect.left}px`, "--player-y": `${playerRect.top}px`, "--playback-cover-scale": coverScale, width: playerRect.width, height: playerRect.height } as CSSProperties} />}
    {hasRail && media && <div ref={rail} className="hand-dock-rail" data-open={railOpen || undefined}
      data-hand-hit={railOpen || undefined} aria-hidden={!railOpen} inert={!railOpen}
      style={{ "--rail-x": `${railRect.left}px`, "--rail-y": `${railRect.top}px`, width: railRect.width, maxHeight: railRect.maxHeight } as CSSProperties}>
      <div className="hand-dock-rail-content">
        <HandPlaybackControls media={media} showNext={!!auto.state.active} />
        {(playlistToggle || clearHand) && <div className="hand-dock-rail-buttons">{playlistToggle}{clearHand}</div>}
      </div>
    </div>}
    {picker && <div className="control-popover hand-playlist-reserve" aria-hidden="true" style={{ ...pickerPosition, height: picker.maxHeight }} />}
    {tip && <div key={hoverSkill?.id ?? "error"} className="skill-tip" role="tooltip" style={{
        left: tip.left, top: tip.top, width: tip.width, translate: tip.upwards ? "0 -100%" : "none",
      }}>
        {skillError || (hoverSkill && <><strong>{t(hoverSkill.title)}</strong>{t(hoverSkill.effect)}</>)}
      </div>}
    {picker && pickerOpen && <DockPlaylistPicker {...playlistPicker} close={closePicker} style={{ ...pickerPosition, maxHeight: picker.maxHeight }} upwards={picker.upwards} />}
  </>;
}
