import { useCallback, useEffect, useRef, useState } from 'react';
import { api, liveRooms } from '../api/client';
import { openEventStream } from '../api/sse';
import { applyEvent, FEED_LINES, type RoomEvent } from '../api/roomView';
import type { FeedItem, Hint, Room } from '../api/types';

/**
 * Loads a value once and on demand; keeps the last good value while reloading. `keep` picks
 * what to show when a value arrives (from a reload or `setData`), given the one shown now:
 * a view that carries a revision uses it to drop a slow, older answer.
 */
export function useLoad<T>(load: () => Promise<T>, deps: unknown[], keep: (current: T | undefined, incoming: T) => T = (_, incoming) => incoming) {
  const [data, setData] = useState<T | undefined>();
  const [error, setError] = useState<Error | undefined>();
  const loadRef = useRef(load);
  loadRef.current = load;
  const keepRef = useRef(keep);
  keepRef.current = keep;
  const put = useCallback((d: T) => setData((cur) => keepRef.current(cur, d)), []);
  const reload = useCallback(() => {
    loadRef.current().then(
      (d) => {
        put(d);
        setError(undefined);
      },
      (e: Error) => setError(e),
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);
  useEffect(reload, [reload]);
  return { data, error, reload, setData: put };
}

/** `closed`: the browser gave up on the stream (the server refused it); a reload starts over. */
export type LinkState = 'connecting' | 'live' | 'retrying' | 'closed';

/**
 * A room kept current: the room, its feed and its hints, refreshed when the server pushes a feed
 * entry over the event stream. Feed entries carry `seq`, so a reconnect asks only for what it missed.
 */
export function useLiveRoom(id: string, adminKey?: string) {
  const room = useLoad<Room>(() => api.room(id, adminKey), [id, adminKey]);
  const hints = useLoad<Hint[]>(() => api.hints(id), [id]);
  const [feed, setFeed] = useState<FeedItem[]>([]);
  const [link, setLink] = useState<LinkState>('connecting');
  const lastSeq = useRef(0);

  useEffect(() => {
    let cancelled = false;
    lastSeq.current = 0;
    setFeed([]);
    const add = (items: FeedItem[]) => {
      const fresh = items.filter((i) => i.seq > lastSeq.current);
      if (fresh.length === 0) return;
      lastSeq.current = fresh[fresh.length - 1].seq;
      setFeed((f) => [...f, ...fresh].slice(-FEED_LINES));
    };
    api.feed(id).then((items) => !cancelled && add(items), () => undefined);

    let pending: ReturnType<typeof setTimeout> | undefined;
    const refresh = () => {
      clearTimeout(pending);
      pending = setTimeout(() => {
        room.reload();
        hints.reload();
      }, 250);
    };
    const stop = openEventStream(api.streamUrl(id), api.streamEvent, {
      onOpen: () => {
        setLink('live');
        api.feed(id, lastSeq.current).then((items) => !cancelled && add(items), () => undefined);
      },
      onRetry: () => setLink('retrying'),
      onClosed: () => setLink('closed'),
      onEvent: (raw) => {
        const data: unknown = JSON.parse(raw);
        // A live room's stream resumes by itself (Last-Event-ID) and says when to start over.
        if (liveRooms) setFeed((f) => applyEvent(f, data as RoomEvent));
        else add([data as FeedItem]);
        refresh();
      },
    });
    return () => {
      cancelled = true;
      clearTimeout(pending);
      stop();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id]);

  return { room, hints, feed, link };
}

/** A value kept in localStorage per browser (for "which slot am I"). Falls back to memory. */
export function useStored<T>(key: string, initial: T): [T, (v: T) => void] {
  const [v, setV] = useState<T>(() => {
    try {
      const raw = localStorage.getItem(key);
      return raw === null ? initial : (JSON.parse(raw) as T);
    } catch {
      return initial;
    }
  });
  const set = useCallback(
    (next: T) => {
      setV(next);
      try {
        localStorage.setItem(key, JSON.stringify(next));
      } catch {
        // storage blocked: keep it for this tab only
      }
    },
    [key],
  );
  return [v, set];
}
