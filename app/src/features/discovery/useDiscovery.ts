import { useCallback, useEffect, useRef, useState } from "react";
import type { RefObject } from "react";
import { flushSync } from "react-dom";
import type { DiscoveryState, DiscoveryStatus, GuiSettings, Song, HandSettings, CollectedHandCard } from "../../types";
import { call, desktop, discoverBatch, getDiscoveryState, replaceDiscoverySong, endDiscoveryPreview, listenDiscoveryState, listenDiscoveryStatus, listenPreviewPointer, listenPreviewKey, listenPreviewAppearance, listenPreviewClosed, onDesktopEvent, hideCurrentWindow, showCurrentWindow, isCurrentWindowVisible, openPlaybackSettings } from "../../services/desktop";
import type { DesktopEvents } from "../../services/desktop";
import { cardFlipEasing, OverlayMotion } from "../../overlayMotion";
import type { OverlayPhase } from "../../overlayMotion";
import { prepareCovers } from "../../prepareCovers";
import { defaultMysteryCover } from "../../assets";
import { platformInfo } from "../../platforms";
import type { Notice } from "../../hooks/useNotice";
import { t, errorText } from "../../i18n";
import type { PreviewKeyEvent } from "./useKeyboardSelection";
import { sameSong } from "./songData";

const emptyDiscovery: DiscoveryState = {
  songs: [], batchEpoch: 0, remainingSongs: 0, replacementsRemaining: 0,
  exclusionEnabled: false, replacementEnabled: false, preview: false,
};
const songArgs = (song: Song) => ({
  platform: song.platform, songId: song.songId, sourceId: song.sourceId,
  sourceKind: song.sourceKind, filename: song.filename,
});

/** Owns discovery requests, cover readiness, playback, cancellation and overlay lifecycle. */
export function useDiscovery({ floating, page, grid, reload, notice, hand }: {
  floating: boolean;
  page: RefObject<string>;
  grid: RefObject<HTMLDivElement | null>;
  reload: () => Promise<void>;
  notice: Notice;
  hand?: HandSettings;
}) {
  const [songs, setSongs] = useState<Song[]>([]);
  const songsRef = useRef<Song[]>([]);
  const [status, setStatus] = useState<DiscoveryState>(emptyDiscovery);
  const statusRef = useRef<DiscoveryState>(emptyDiscovery);
  const pendingStatus = useRef<DiscoveryStatus | null>(null);
  const [slotRevision, setSlotRevision] = useState<number[]>([]);
  const [replacing, setReplacing] = useState<number | null>(null);
  const replacingRef = useRef<number | null>(null);
  const [flipping, setFlipping] = useState<number | null>(null);
  const replacementAnimation = useRef<Animation | null>(null);
  const [entering, setEntering] = useState(false);
  const entranceAnimations = useRef<Animation[]>([]);
  const stopEntrance = useCallback(() => {
    entranceAnimations.current.forEach((animation) => animation.cancel());
    entranceAnimations.current = [];
  }, []);
  const [previewGui, setPreviewGui] = useState<GuiSettings | null>(null);
  const [previewPointer, setPreviewPointer] = useState<{ x: number; y: number } | null>(null);
  const [previewKey, setPreviewKey] = useState<{ event: PreviewKeyEvent; sequence: number } | null>(null);
  const previewKeySequence = useRef(0);
  const commitState = useCallback((next: DiscoveryState, replacement = false) => {
    const previous = songsRef.current;
    const batch = next.songs.map((song, i) => sameSong(song, previous[i]) ? previous[i] : song);
    songsRef.current = batch;
    const latest = pendingStatus.current;
    const prepared = { ...next, ...(latest?.batchEpoch === next.batchEpoch && latest.preview === next.preview ? latest : {}), songs: batch };
    pendingStatus.current = null;
    statusRef.current = prepared;
    setStatus(prepared);
    if (!next.preview) {
      setPreviewGui(null);
      setPreviewPointer(null);
      setPreviewKey(null);
    }
    setSongs(batch);
    setSlotRevision((revisions) => batch.map((song, i) =>
      replacement ? (revisions[i] || 0) + (song !== previous[i] ? 1 : 0)
        : song === previous[i] ? (revisions[i] || 0) : 0));
  }, []);
  const presentReplacement = useCallback(async (index: number, load: () => Promise<DiscoveryState>, isCurrent: () => boolean) => {
    if (!isCurrent()) return;
    replacementAnimation.current?.cancel();
    const card = grid.current?.children[index]?.querySelector<HTMLElement>(".song-card-flip");
    if (!card?.animate || window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
      const next = await load();
      if (isCurrent()) commitState(next, true);
      return;
    }
    const options: KeyframeAnimationOptions = { duration: 180, easing: cardFlipEasing, fill: "both" };
    const toBack = card.animate(
      [{ transform: "rotateY(0deg)" }, { transform: "rotateY(180deg)" }],
      options,
    );
    replacementAnimation.current = toBack;
    setFlipping(index);
    const release = (animation: Animation) => {
      animation.cancel();
      if (replacementAnimation.current === animation) {
        replacementAnimation.current = null;
        setFlipping(null);
      }
    };
    try {
      const [next, turned] = await Promise.allSettled([load(), toBack.finished]);
      if (turned.status === "rejected" || !isCurrent()) return;
      // Keep the back visible until the new front is ready, or return to the original on failure.
      if (next.status === "fulfilled") flushSync(() => commitState(next.value, true));
      if (toBack.playState === "idle") return;
      const toFront = card.animate(
        [{ transform: "rotateY(180deg)" }, { transform: "rotateY(0deg)" }],
        options,
      );
      replacementAnimation.current = toFront;
      const finish = () => release(toFront);
      void toFront.finished.then(finish, finish);
      if (next.status === "rejected") throw next.reason;
    } finally {
      release(toBack);
    }
  }, [commitState, grid]);
  useEffect(() => () => {
    replacementAnimation.current?.cancel();
    replacementAnimation.current = null;
    stopEntrance();
  }, [stopEntrance]);
  const commitSongs = useCallback((batch: Song[]) => {
    commitState({ ...statusRef.current, songs: batch });
  }, [commitState]);
  const prepareBatch = useCallback(async (batch: Song[]) => {
    const previous = songsRef.current;
    const changed = batch.filter((song, index) => !sameSong(song, previous[index]));
    if (!changed.length) return batch.map((_, index) => previous[index]);
    const prepared = await prepareCovers(changed, defaultMysteryCover);
    let index = 0;
    // A history/status event carries covers again, but unchanged cards are already decoded.
    return batch.map((song, slot) => sameSong(song, previous[slot]) ? previous[slot] : prepared[index++]);
  }, []);
  const [loading, setLoading] = useState(false);
  const [songError, setSongError] = useState("");
  const [playing, setPlaying] = useState("");
  const [collecting, setCollecting] = useState("");
  const playingRef = useRef("");
  const [cancelling, setCancelling] = useState(false);
  const cancellingRef = useRef(false);
  const cancelSequence = useRef(0);
  const [batchRevision, setBatchRevision] = useState(0);
  const [overlayPhase, setOverlayPhase] = useState<OverlayPhase>("closed");
  const motion = useRef<OverlayMotion | null>(null);
  if (!motion.current)
    motion.current = new OverlayMotion(
      setOverlayPhase,
      hideCurrentWindow,
      showCurrentWindow,
      () =>
        new Promise((resolve) => window.requestAnimationFrame(() => {
          const transitions = document.querySelector(".floating-shell")?.getAnimations({ subtree: true })
            .filter((animation) => animation instanceof CSSTransition
              && ["opacity", "transform"].includes(animation.transitionProperty)) || [];
          void Promise.all(transitions.map((animation) => animation.finished.catch(() => {}))).then(() => resolve());
        })),
    );
  const loadingRef = useRef(false);
  const discoveryRequest = useRef(0);
  const stateDelivery = useRef(0);
  const invalidateBatch = useCallback((clear = true) => {
    replacementAnimation.current?.cancel();
    replacementAnimation.current = null;
    replacingRef.current = null;
    setFlipping(null);
    setReplacing(null);
    stopEntrance();
    const revision = ++discoveryRequest.current;
    ++stateDelivery.current;
    pendingStatus.current = null;
    setBatchRevision(revision);
    setCollecting("");
    songsRef.current = [];
    if (clear) {
      setEntering(false);
      setSongs([]);
    }
    return revision;
  }, [stopEntrance]);
  const discoveryPending = useRef<Promise<void>>(Promise.resolve());
  const cancelPromise = useRef<Promise<void>>(Promise.resolve());
  const lastRecordedDisplay = useRef("");
  useEffect(() => {
    if (loading || songError || !songs.length || status.preview || (floating ? !motion.current!.visible : page.current !== "discover")) return;
    const signature = `${discoveryRequest.current}:${JSON.stringify(songs.map((song) => [song.platform, song.songId, song.sourceId, song.sourceKind]))}`;
    if (lastRecordedDisplay.current === signature) return;
    lastRecordedDisplay.current = signature;
    // The entrance keeps loading active until the cover-ready fronts are visible.
    call<boolean>("record_discovery_displayed", { args: songs.map(songArgs) })
      .catch((error) => notice(errorText(error), true));
  }, [loading, songError, songs, status.preview, floating, notice, page]);
  const scrawl = useRef<string | null>(null);
  const discover = useCallback((force = false) => {
    if (loadingRef.current || cancellingRef.current) return discoveryPending.current;
    const request = invalidateBatch();
    const isCurrent = () => request === discoveryRequest.current;
    const animate = floating && motion.current!.visible && !statusRef.current.preview
      && !window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    loadingRef.current = true;
    const start = () => {
      setLoading(true);
      setSongError("");
      setEntering(animate);
    };
    if (animate) flushSync(start);
    else start();
    const task = (async () => {
      try {
        const surface = animate ? grid.current : null;
        const fade = surface?.animate?.([{ opacity: 0 }, { opacity: 1 }], { duration: 160, easing: "ease-out" });
        const faded = fade?.finished.catch(() => {});
        if (fade) entranceAnimations.current = [fade];
        const next = await discoverBatch(force);
        const batch = await prepareBatch(next.songs);
        if (!isCurrent()) return;
        if (surface && faded && batch.length) {
          await faded;
          if (!isCurrent()) return;
          // Mount the fronts behind the backs before starting the shared turn.
          flushSync(() => commitState({ ...next, songs: batch }));
          const turns = Array.from(surface.querySelectorAll<HTMLElement>(".song-card-flip"), (card) => card.animate(
            [{ transform: "rotateY(180deg)" }, { transform: "rotateY(0deg)" }],
            { duration: 300, easing: cardFlipEasing, fill: "both" },
          ));
          entranceAnimations.current = turns;
          await Promise.all(turns.map((turn) => turn.finished.catch(() => {})));
        } else commitState({ ...next, songs: batch });
      } catch (e) {
        if (isCurrent()) { scrawl.current = null; setSongError(errorText(e)); }
      } finally {
        const finish = () => {
          loadingRef.current = false;
          setLoading(false);
          if (isCurrent()) setEntering(false);
        };
        if (animate && isCurrent()) {
          flushSync(finish);
          stopEntrance();
        } else finish();
      }
    })();
    discoveryPending.current = task;
    return task;
  }, [invalidateBatch, commitState, prepareBatch, grid, floating, stopEntrance]);
  const cancel = useCallback(() => {
    scrawl.current = null;
    if (cancellingRef.current) return cancelPromise.current;
    if (floating && !motion.current!.visible) return Promise.resolve();
    const request = invalidateBatch(false);
    const cancelId = ++cancelSequence.current;
    cancellingRef.current = true;
    setCancelling(true);
    const pending = discoveryPending.current;
    const task = (async () => {
      const closing = floating
        ? motion.current!.close()
        : Promise.resolve(false);
      try {
        if (statusRef.current.preview) await endDiscoveryPreview();
        else await call("report_cancelled");
        await pending;
      } catch (e) {
        notice(errorText(e), true);
      }
      await closing.catch((e) => notice(errorText(e), true));
      if (request === discoveryRequest.current) {
        setEntering(false);
        commitSongs([]);
        statusRef.current = emptyDiscovery;
        setStatus(emptyDiscovery);
        setPreviewGui(null);
        setPreviewPointer(null);
        setPreviewKey(null);
        setSongError("");
      }
      if (cancelId === cancelSequence.current) {
        cancellingRef.current = false;
        setCancelling(false);
      }
    })();
    cancelPromise.current = task;
    return task;
  }, [notice, invalidateBatch, commitSongs, floating]);
  useEffect(() => {
    if (!desktop) return;
    let active = true;
    const removers: Array<() => void> = [];
    const attach = <E extends "library-changed" | "preferences-changed" | "show-overlay" | "show-scrawl" | "cancel-overlay">(event: E, handler: (payload: DesktopEvents[E]) => void) =>
      onDesktopEvent(event, handler).then((fn) => {
        if (active) removers.push(fn);
        else fn();
      });
    const configurationChanged = (change: { discoveryInvalidated?: boolean } | void, readPreferences = true) => {
      if (change?.discoveryInvalidated === false) {
        // Unrelated sources, remarks and shortcuts do not reset the visible batch or keyboard focus.
        if (readPreferences) reload().catch((e) => notice(errorText(e), true));
        return;
      }
      scrawl.current = null;
      const request = invalidateBatch();
      const pending = discoveryPending.current;
      Promise.all([readPreferences ? reload() : Promise.resolve(), pending])
        .then(() => {
          if (
            request === discoveryRequest.current &&
            (floating
              ? motion.current!.visible
              : page.current === "discover")
          )
            discover();
        })
        .catch((e) => notice(errorText(e), true));
    };
    attach("library-changed", configurationChanged);
    attach("preferences-changed", (change) => configurationChanged(change, false));
    listenDiscoveryStatus((payload) => {
      if (!active) return;
      pendingStatus.current = payload;
      const previous = statusRef.current;
      if (payload.batchEpoch !== previous.batchEpoch || payload.preview !== previous.preview
        || playingRef.current || cancellingRef.current || replacingRef.current !== null
        || (loadingRef.current && !songsRef.current.length)) return;
      const next = { ...previous, ...payload };
      statusRef.current = next;
      setStatus(next);
    }).then((fn) => { if (active) removers.push(fn); else fn(); });
    listenDiscoveryState(async (payload) => {
      if (!active || loadingRef.current || replacingRef.current !== null || playingRef.current || cancellingRef.current) return;
      if (payload.preview && floating && !motion.current!.visible) {
        const intent = motion.current!.open();
        window.setTimeout(() => motion.current!.finishOpen(intent), 380);
      }
      if (
        floating &&
        (!motion.current!.visible ||
          (playingRef.current && !payload.songs.length))
      )
        return;
      const request = discoveryRequest.current;
      const delivery = ++stateDelivery.current;
      pendingStatus.current = null;
      const prepared = await prepareBatch(payload.songs);
      const isCurrent = () => (
        active && request === discoveryRequest.current && delivery === stateDelivery.current &&
        (!floating || motion.current!.visible)
      );
      if (!isCurrent()) return;
      const changedSlots = prepared.map((song, i) => song.songId !== songsRef.current[i]?.songId ? i : -1).filter(i => i >= 0);
      const replacingSlots = prepared.length === songsRef.current.length && changedSlots.length > 0;
      const next = { ...payload, songs: prepared };
      if (!payload.preview && replacingSlots && changedSlots.length === 1 && payload.replacementsRemaining < statusRef.current.replacementsRemaining) {
        await presentReplacement(changedSlots[0], () => Promise.resolve(next), isCurrent);
      } else {
        if (changedSlots.length) replacementAnimation.current?.cancel();
        commitState(next, replacingSlots);
      }
    }).then((fn) => {
      if (active) removers.push(fn);
      else fn();
    });
    if (floating) {
      for (const attachment of [
        listenPreviewPointer((point) => setPreviewPointer((current) =>
          current && current.x === point.x && current.y === point.y ? current : point)),
        listenPreviewKey((event) => setPreviewKey({ event: { ...event, isComposing: false }, sequence: ++previewKeySequence.current })),
        listenPreviewAppearance((gui) => setPreviewGui(gui)),
        listenPreviewClosed(() => {
          const request = invalidateBatch(false);
          statusRef.current = emptyDiscovery;
          setPreviewPointer(null);
          setPreviewKey(null);
          void motion.current!.close().then(() => {
            // Preserve draft dimensions and transparency until the exit animation is hidden.
            if (request === discoveryRequest.current) {
              setEntering(false);
              commitSongs([]);
            }
          });
        }),
      ]) attachment.then((fn) => { if (active) removers.push(fn); else fn(); });
    }
    if (floating) {
      const open = (platform: string | null) => {
        scrawl.current = platform;
        const intent = motion.current!.open();
        const request = invalidateBatch();
        window.setTimeout(() => motion.current!.finishOpen(intent), 380);
        Promise.all([cancelPromise.current, discoveryPending.current]).then(() => {
          if (
            active &&
            request === discoveryRequest.current &&
            motion.current!.isCurrent(intent)
          ) {
            reload().catch(() => { });
            void getDiscoveryState().then(async (current) => {
              if (!active || request !== discoveryRequest.current || !motion.current!.isCurrent(intent)) return;
              if (current.preview) {
                const batch = await prepareBatch(current.songs);
                if (active && request === discoveryRequest.current && motion.current!.isCurrent(intent))
                  commitState({ ...current, songs: batch });
              } else {
                // The current snapshot already has the status bar's layout flags.
                const openingStatus = { ...current, songs: [] };
                statusRef.current = openingStatus;
                setStatus(openingStatus);
                await discover(platform !== null);
              }
            }).catch((error) => notice(errorText(error), true));
          }
        });
      };
      attach("show-overlay", () => open(null));
      attach("show-scrawl", open);
      attach("cancel-overlay", () => {
        if (motion.current!.visible) cancel();
      });
      const initialRequest = discoveryRequest.current;
      isCurrentWindowVisible()
        .then((visible) => {
          if (visible && active)
            if (initialRequest === discoveryRequest.current) open(null);
        })
        .catch(() => { });
    }
    return () => {
      active = false;
      removers.forEach((fn) => fn());
    };
  }, [reload, discover, cancel, notice, invalidateBatch, commitSongs, commitState, prepareBatch, presentReplacement, floating, page]);
  const replace = async (song: Song) => {
    if (song.mysteryMode || statusRef.current.preview || !statusRef.current.replacementEnabled || statusRef.current.replacementsRemaining < 1
      || replacingRef.current !== null || replacementAnimation.current || playingRef.current || loadingRef.current || cancellingRef.current
      || !songsRef.current.includes(song) || (floating ? !motion.current!.visible : page.current !== "discover")) return;
    const index = songsRef.current.indexOf(song);
    const request = discoveryRequest.current;
    const isCurrent = () => request === discoveryRequest.current && !cancellingRef.current;
    const epoch = statusRef.current.batchEpoch;
    ++stateDelivery.current;
    replacingRef.current = index;
    setReplacing(index);
    try {
      await presentReplacement(index, async () => {
        const next = await replaceDiscoverySong(songArgs(song), epoch);
        return isCurrent() ? { ...next, songs: await prepareBatch(next.songs) } : next;
      }, isCurrent);
    } catch (error) {
      if (request === discoveryRequest.current) notice(errorText(error), true);
    } finally {
      if (request === discoveryRequest.current) {
        replacingRef.current = null;
        setReplacing(null);
      }
    }
  };
  const play = async (song: Song) => {
    if (statusRef.current.preview || replacingRef.current !== null || replacementAnimation.current || playingRef.current || loadingRef.current || cancellingRef.current || !songsRef.current.includes(song)
      || (floating ? !motion.current!.visible : page.current !== "discover")) return;
    const request = discoveryRequest.current;
    ++stateDelivery.current;
    setPlaying(song.songId);
    playingRef.current = song.songId;
    let collected: DiscoveryState | null = null;
    try {
      const platform = scrawl.current;
      const remaining = () => call<number>("scrawl_remaining", { platform });
      if (platform) {
        if (!hand?.enabled || !await remaining()) { await cancel(); return; }
        if (request !== discoveryRequest.current) return;
      }
      if (hand?.enabled) {
        const element = Array.from(document.querySelectorAll<HTMLElement>(".song-card")).find((e) => e.dataset.songId === song.songId);
        const rect = element?.getBoundingClientRect();
        const next = await call<CollectedHandCard>("collect_hand_card", { args: songArgs(song), batchEpoch: statusRef.current.batchEpoch });
        if (request !== discoveryRequest.current) return;
        collected = next.discovery;
        const repeat = platform && await remaining() > 0;
        if (request !== discoveryRequest.current) return;
        const keepOpen = platform ? repeat : hand.keepDiscoveryOpen && next.discovery.songs.length > 0;
        const receive = () => call("show_collected_hand_card", { id: next.id,
          mysteryCover: song.mysteryMode ? song.coverDataUri : null,
          origin: rect ? { left: rect.left, top: rect.top, width: rect.width, height: rect.height } : null });
        if (floating && !keepOpen) {
          setCollecting(song.songId);
          await motion.current!.close(receive);
          if (request !== discoveryRequest.current) return;
        } else await receive();
        if (request !== discoveryRequest.current) return;
        if (repeat) {
          await discover(true);
          return;
        }
        scrawl.current = null;
        if (keepOpen) { commitState(next.discovery); return; }
      } else {
        await call("play_song", { args: songArgs(song) });
        if (request === discoveryRequest.current && floating) await motion.current!.close();
      }
      if (request === discoveryRequest.current) commitSongs([]);
      if (!floating)
        notice(
          hand?.enabled ? t("已加入手牌") : t("已在 {p0} 中打开。", { p0: t(platformInfo(song.platform).label) }),
        );
    } catch (e) {
      if (request === discoveryRequest.current) scrawl.current = null;
      if (collected && request === discoveryRequest.current) commitState(collected);
      notice(errorText(e), true, hand?.enabled ? undefined : { label: t("检查播放连接"), run: () => {
        void openPlaybackSettings().catch(error => notice(errorText(error), true));
      } });
    } finally {
      setCollecting("");
      playingRef.current = "";
      setPlaying("");
    }
  };
  return { songs, status, replacing, flipping, slotRevision, previewGui, previewPointer, previewKey, loading, entering, songError, playing, collecting, cancelling,
    batchRevision, overlayPhase, discover, cancel, play, replace };
}
