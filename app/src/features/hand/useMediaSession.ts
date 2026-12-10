import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { controlMediaSession, desktop, getMediaSession, refreshMediaSession, onDesktopEvent, watchMediaSession, getPlaybackLike, setPlaybackLike, type PlaybackLike } from "../../services/desktop";
import { errorText } from "../../i18n";
import { emptyMediaSession, mergeMediaSession, type MediaAction, type MediaSessionUpdate } from "./mediaSession";
import { idleAutoHandState, type AutoHandState } from "./autoHandState";

export interface MediaController {
  state: import("./mediaSession").MediaSessionState;
  pending: boolean;
  error: string;
  control: (action: MediaAction) => Promise<void>;
  masked: boolean;
  like?: PlaybackLike;
  likePending?: boolean;
  toggleLike?: () => Promise<void>;
}

export function useMediaSession(visible: boolean, lock: AutoHandState = idleAutoHandState, expanded = visible): MediaController {
  const [state, setState] = useState(emptyMediaSession);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const [like, setLike] = useState<PlaybackLike>();
  const [likePending, setLikePending] = useState(false);
  const likeInFlight = useRef(false);
  const recheckLike = useRef<(() => void) | null>(null);
  const [watching, setWatching] = useState(false);
  const inFlight = useRef(false);
  const [revealedToken, setRevealedToken] = useState<number | null>(null);
  const currentLock = useRef(lock); currentLock.current = lock;
  useEffect(() => {
    if (!desktop || !visible) return;
    let cancelled = false;
    const accept = (next: MediaSessionUpdate) => { if (!cancelled) setState(old => mergeMediaSession(old, next)); };
    const subscription = onDesktopEvent("media-session-changed", accept);
    const errors = onDesktopEvent("media-session-error", error => { if (!cancelled) setError(errorText(error)); });
    void subscription.then(async () => {
      if (cancelled) return;
      await watchMediaSession(true);
      if (cancelled) return;
      setWatching(true);
      accept(await getMediaSession());
    }).catch(error => { if (!cancelled) setError(errorText(error)); });
    return () => {
      cancelled = true;
      setWatching(false);
      void subscription.then(stop => stop());
      void errors.then(stop => stop());
      void watchMediaSession(false).catch(() => {});
    };
  }, [visible]);
  useLayoutEffect(() => {
    setRevealedToken(null);
    if (!desktop || !visible || !watching || lock.busy) return;
    let cancelled = false, retry: ReturnType<typeof setTimeout> | undefined;
    const refresh = async () => {
      try {
        const next = await refreshMediaSession();
        if (cancelled || currentLock.current.busy || currentLock.current.token !== lock.token) return;
        setState(old => mergeMediaSession(old, next));
        setRevealedToken(lock.token); setError("");
      } catch (error) {
        if (!cancelled) { setError(errorText(error)); retry = setTimeout(refresh, 1000); }
      }
    };
    void refresh();
    return () => { cancelled = true; clearTimeout(retry); };
  }, [visible, watching, lock.busy, lock.token]);
  const control = useCallback(async (action: MediaAction) => {
    if (inFlight.current) return;
    inFlight.current = true; setPending(true); setError("");
    try { await controlMediaSession(state.sessionId, action); }
    catch (error) { setError(errorText(error)); }
    finally { inFlight.current = false; setPending(false); }
  }, [state.sessionId]);
  const masked = lock.busy || revealedToken !== lock.token;
  useLayoutEffect(() => {
    setLike(undefined);
    if (!desktop || !visible || !expanded || masked) return;
    let active = true, version = 0;
    const read = async () => {
      if (!active) return;
      const request = ++version;
      try {
        const result = await getPlaybackLike();
        if (active && request === version) setLike(previous => result.signedIn && result.liked === null && result.canLike &&
          previous?.trackRevision === result.trackRevision && previous.liked !== null ? { ...result, liked: previous.liked } : result);
      } catch (error) {
        if (active && request === version) {
          setLike(undefined);
          setError(errorText(error));
        }
      }
    };
    const invalidate = () => {
      if (!active) return;
      setLike(undefined);
      void read();
    };
    recheckLike.current = invalidate;
    const events = [
      onDesktopEvent("account-changed", invalidate),
      onDesktopEvent("playback-like-changed", read),
      onDesktopEvent("library-changed", change => {
        if (change?.discoveryInvalidated !== false) invalidate();
      }),
    ];
    void read();
    return () => {
      active = false;
      recheckLike.current = null;
      events.forEach(event => { void event.then(stop => stop()).catch(() => {}); });
    };
  }, [visible, expanded, masked, state.trackRevision, state.platform]);
  const toggleLike = useCallback(async () => {
    if (likeInFlight.current || masked || !like?.signedIn || !like.canLike || like.trackRevision !== state.trackRevision) return;
    likeInFlight.current = true;
    setLikePending(true); setError("");
    const liked = !like.liked;
    try {
      await setPlaybackLike(like.trackRevision, liked);
      setLike(previous => previous === like ? { ...previous, liked } : previous);
    } catch (error) {
      setError(errorText(error));
      recheckLike.current?.();
    }
    finally { likeInFlight.current = false; setLikePending(false); }
  }, [like, masked, state.trackRevision]);
  return useMemo(() => ({ state, pending, error, control, masked, like, likePending, toggleLike }),
    [state, pending, error, control, masked, like, likePending, toggleLike]);
}
