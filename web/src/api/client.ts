import { markSignedOut } from './account';
import { liveVersion, type Game, type GameList, type GamePage } from './catalogue';
import { getGuestKey } from '../lib/guestKey';
import { rememberGuestKey, type Lobby, type LobbyRef, type NewLobby, type SeatOptions, type WorldStatus } from './lobby';
import { toHint, toRoom, type RoomView } from './roomView';
import { toApWorld, toManifest, toPlayers, type ApWorldRecord, type ManifestRecord, type YamlRecord } from './uploads';
import type {
  ApiError,
  AuditEntry,
  CreateRoomRequest,
  FeedItem,
  GeneratedWorld,
  GameCatalog,
  Hint,
  HintStatus,
  Room,
  RoomRules,
  RoomState,
  RoomSummary,
  Slot,
  SlotNo,
} from './types';

export class HttpError extends Error {
  constructor(
    public status: number,
    public body: ApiError,
  ) {
    super(body.error);
  }
}

async function call<T>(method: string, path: string, opts: { body?: unknown; raw?: Blob; headers?: Record<string, string> } = {}): Promise<T> {
  const headers: Record<string, string> = { ...opts.headers };
  let body: BodyInit | undefined;
  if (opts.raw) body = opts.raw;
  else if (opts.body !== undefined) {
    headers['Content-Type'] = 'application/json';
    body = JSON.stringify(opts.body);
  }
  const res = await fetch(path, { method, headers, body });
  if (res.status === 401) {
    markSignedOut();
    throw new HttpError(401, { error: 'Sign in to continue.' });
  }
  const text = await res.text();
  let data: unknown;
  try {
    data = text ? JSON.parse(text) : undefined;
  } catch {
    data = undefined;
  }
  if (!res.ok) {
    // The upload API answers errors in plain text; the stub answers `{ error }`.
    const body = (data as ApiError | undefined)?.error ? (data as ApiError) : { error: text || res.statusText };
    throw new HttpError(res.status, body);
  }
  return data as T;
}

const enc = encodeURIComponent;

/** A lobby call: the invite secret, and the guest key when this browser has one; a new guest key is kept. */
/**
 * Claims sent before this browser has a guest key take turns, so a second quick claim waits for
 * the first to bring the key back instead of making a second guest (and stranding a seat).
 */
let keylessClaims: Promise<unknown> = Promise.resolve();

async function lobbyCall<T>(r: LobbyRef, method: string, path: string, body?: unknown): Promise<T> {
  const send = async () => {
    const headers: Record<string, string> = { 'X-Invite-Secret': r.secret };
    const guest = await getGuestKey();
    if (guest) headers['X-Guest-Key'] = guest;
    const out = await call<T>(method, `/api/lobbies/${enc(r.key)}${path}`, { body, headers });
    if (out && typeof out === 'object') await rememberGuestKey(out);
    return out;
  };
  if (!path.endsWith('/claim') || (await getGuestKey())) return send();
  const turn = keylessClaims.then(send, send);
  keylessClaims = turn.catch(() => undefined);
  return turn;
}

// Set by vite.config.ts when the dev server proxies /api/worlds to the server's admin API.
declare const __CONSTELLATION_ADMIN_API__: boolean | undefined;
const adminApi = typeof __CONSTELLATION_ADMIN_API__ !== 'undefined' && __CONSTELLATION_ADMIN_API__;

/**
 * True when the pages show a real room from the server (the admin proxy is on): rooms are
 * generated worlds, by world id, read through `/api/worlds/:id/room`. False: the stub's demo data.
 */
export const liveRooms = adminApi;

const POLL_MS = 1000;
/** Polls after `done` before deciding the server does not host worlds (no `--rooms`); it scans every 2 s. */
const ROOM_POLLS = 30;

/**
 * Generate the room's world on the server from the uploaded files and wait until the server
 * hosts it as a room. Every player must come from an uploaded YAML (the server has no defaults).
 */
export async function generateWorld(
  req: CreateRoomRequest,
  wait: (ms: number) => Promise<void> = (ms) => new Promise((r) => setTimeout(r, ms)),
): Promise<GeneratedWorld> {
  if (req.rules.password) {
    throw new Error('A room password cannot be set from this page yet; the server sets it (CONSTELLATION_ROOM_PASSWORD)');
  }
  if (req.players.length === 0 || req.players.some((p) => !p.yamlId)) {
    throw new Error('Every player needs an uploaded YAML to generate on the server');
  }
  const yamls = [...new Set(req.players.map((p) => p.yamlId))];
  const body = req.manifest ? { manifest: req.manifest.id, yamls } : legacyBody(req.apworlds, yamls);
  const job = await call<{ id: string }>('POST', '/api/worlds', { body });
  for (let done = 0; done < ROOM_POLLS; ) {
    const s = await call<WorldStatus>('GET', `/api/worlds/${enc(job.id)}`);
    if (s.status === 'failed') throw new Error(`Generation failed: ${s.error ?? 'no reason given'}`);
    if (s.room_key && s.address) return { id: s.id, seed: s.seed_name ?? '', roomKey: s.room_key, address: s.address };
    if (s.status === 'done') done += 1;
    await wait(POLL_MS);
  }
  throw new Error('The world was generated but the server never hosted it; start the server with --rooms');
}

/**
 * A legacy world's request: uploaded files by id, catalogue games by name (the server picks each
 * one's newest live version and the room keeps it).
 */
export function legacyBody(apworlds: CreateRoomRequest['apworlds'], yamls: (string | undefined)[]) {
  const games = [...new Set(apworlds.flatMap((w) => (w.catalogue ? [w.catalogue] : [])))];
  const files = [...new Set(apworlds.filter((w) => !w.catalogue).map((w) => w.id))];
  return games.length > 0 ? { apworlds: files, games, yamls } : { apworlds: files, yamls };
}

/** A row of `GET /api/rooms` (crates/server/src/worlds.rs `list_rooms`). `id` is the world, null for a room made before accounts. */
export interface OwnedRoom {
  id: string | null;
  name: string;
  room_key: string;
  owner: string | null;
  age_secs: number;
  /** The caller's role on this room. */
  role: 'owner' | 'admin';
}

/** `GET /api/admins`: the server's admins; `server`: named in its settings, not removable here. */
export interface SiteAdmins {
  admins: { name: string; server: boolean }[];
}

/** `GET /api/rooms/:key/admins`: who may manage a room, and the caller's own role on it. */
export interface RoomAdmins {
  owner: string | null;
  admins: string[];
  role: 'owner' | 'admin';
}

/** The list row as the room list shows it: a live room has no player counts or state to show yet. */
export function ownedRoomToSummary(r: OwnedRoom, now = Date.now()): RoomSummary {
  return {
    id: r.id ?? r.room_key,
    name: r.name,
    state: 'running',
    createdAt: new Date(now - r.age_secs * 1000).toISOString(),
    slots: 0,
    slotsOnline: 0,
    slotsDone: 0,
    games: [],
    code: null,
  };
}

/** Every game in the catalogue, following its pages (at most `pages` of them). */
export async function allGames(pages = 20): Promise<GameList['items']> {
  const out: GameList['items'] = [];
  let after: string | null = null;
  for (let n = 0; n < pages; n++) {
    const page: GameList = await call<GameList>('GET', `/api/games${after === null ? '' : `?after=${enc(after)}`}`);
    out.push(...page.items);
    if (page.next === null) break;
    after = page.next;
  }
  return out;
}

/**
 * Every catalogue game with a live version, by reading each game's page (the list does not say
 * which have one). A game whose page cannot be read is left out.
 */
export async function liveGames(): Promise<Game[]> {
  const games = await allGames();
  const pages = await Promise.all(games.map((g) => call<GamePage>('GET', `/api/games/${enc(g.name)}`).catch(() => undefined)));
  return games.filter((_, i) => {
    const p = pages[i];
    return p !== undefined && liveVersion(p) !== undefined;
  });
}

export const api = {
  /** The stub's demo games (not on a real server): what it generates without a world file, and the names it knows. */
  games: () => call<{ builtin: string[]; known: string[] }>('GET', '/api/stub/games'),
  /** The stub's item and location list of a game, for the demo admin page. */
  catalog: (game: string) => call<GameCatalog>('GET', `/api/stub/games/${enc(game)}`),
  /** The game catalogue. */
  catalogue: {
    list: () => allGames(),
    page: (game: string) => call<GamePage>('GET', `/api/games/${enc(game)}`),
    create: (name: string, description: string) => call<GamePage>('POST', '/api/games', { body: { name, description } }),
    addVersion: (game: string, v: { version: string; note: string; apworld: string }) =>
      call<GamePage>('POST', `/api/games/${enc(game)}/versions`, { body: v }),
    withdraw: (game: string, version: string) => call<GamePage>('POST', `/api/games/${enc(game)}/versions/${enc(version)}/withdraw`),
    /** An admin approves a live version, which lists its game for everyone. */
    approve: (game: string, version: string) => call<GamePage>('POST', `/api/games/${enc(game)}/versions/${enc(version)}/approve`),
    addOwner: (game: string, name: string) => call<GamePage>('PUT', `/api/games/${enc(game)}/owners/${enc(name)}`),
    removeOwner: (game: string, name: string) => call<GamePage>('DELETE', `/api/games/${enc(game)}/owners/${enc(name)}`),
  },
  /** Lobbies: seats each player claims, with their own game and options. */
  lobby: {
    create: (req: NewLobby) => call<Lobby>('POST', '/api/lobbies', { body: req }),
    get: (r: LobbyRef) => lobbyCall<Lobby>(r, 'GET', ''),
    claim: (r: LobbyRef, n: number, name?: string) => lobbyCall<Lobby>(r, 'POST', `/seats/${n}/claim`, name === undefined ? undefined : { name }),
    leave: (r: LobbyRef, n: number) => lobbyCall<Lobby>(r, 'POST', `/seats/${n}/leave`),
    setGame: (r: LobbyRef, n: number, catalogue: string) => lobbyCall<Lobby>(r, 'PUT', `/seats/${n}/game`, { catalogue }),
    options: (r: LobbyRef, n: number) => lobbyCall<SeatOptions>(r, 'GET', `/seats/${n}/options`),
    saveOptions: (r: LobbyRef, n: number, name: string, options: Record<string, unknown>) =>
      lobbyCall<Lobby>(r, 'PUT', `/seats/${n}/options`, { name, options }),
    ready: (r: LobbyRef, n: number) => lobbyCall<Lobby>(r, 'POST', `/seats/${n}/ready`),
    unready: (r: LobbyRef, n: number) => lobbyCall<Lobby>(r, 'POST', `/seats/${n}/unready`),
    lock: (r: LobbyRef) => lobbyCall<Lobby>(r, 'POST', '/lock'),
    unlock: (r: LobbyRef) => lobbyCall<Lobby>(r, 'POST', '/unlock'),
    generate: (r: LobbyRef) => lobbyCall<Lobby>(r, 'POST', '/generate'),
  },
  /** A world job's status (`GET /api/worlds/:id`); the stub answers it for rooms it made from a lobby. */
  world: (id: string) => call<WorldStatus>('GET', `/api/worlds/${enc(id)}`),
  /** Every stored `.apworld` record (`GET /api/apworlds`). */
  apworldRecords: () => call<ApWorldRecord[]>('GET', '/api/apworlds'),
  /** Inspected and stored by the server; the same file again returns the stored one. */
  uploadApWorld: (f: File) => call<ApWorldRecord>('PUT', `/api/apworlds?name=${enc(f.name)}`, { raw: f }).then(toApWorld),
  /** Checked by the server's engine; the game and version are read from the file. */
  uploadManifest: (f: File) => call<ManifestRecord>('PUT', `/api/manifests?name=${enc(f.name)}`, { raw: f }).then(toManifest),
  /** One player per document in the file. */
  uploadPlayerFile: (f: File) => call<YamlRecord>('PUT', `/api/yamls?name=${enc(f.name)}`, { raw: f }).then(toPlayers),

  /** Live: the rooms the signed-in account owns or administers. */
  rooms: (): Promise<RoomSummary[]> =>
    adminApi ? call<OwnedRoom[]>('GET', '/api/rooms').then((rs) => rs.map((r) => ownedRoomToSummary(r))) : call<RoomSummary[]>('GET', '/api/rooms'),
  /** The server's admins (#270): admins only, 403 for anyone else. */
  siteAdmins: {
    list: () => call<SiteAdmins>('GET', '/api/admins'),
    add: (name: string) => call<SiteAdmins>('PUT', `/api/admins/${enc(name)}`),
    remove: (name: string) => call<SiteAdmins>('DELETE', `/api/admins/${enc(name)}`),
  },
  /** The admins of a room by its key; 404 for anyone with no role on it. Removing yourself answers nothing (204). */
  roomAdmins: (key: string) => ({
    list: () => call<RoomAdmins>('GET', `/api/rooms/${enc(key)}/admins`),
    add: (name: string) => call<RoomAdmins>('PUT', `/api/rooms/${enc(key)}/admins/${enc(name)}`),
    remove: (name: string) => call<RoomAdmins | undefined>('DELETE', `/api/rooms/${enc(key)}/admins/${enc(name)}`),
  }),
  resolveCode: (code: string) => call<{ roomId: string }>('GET', `/api/codes/${enc(code)}`),
  /** With the admin API, the server generates and hosts the world, and the room is that world. */
  createRoom: (req: CreateRoomRequest): Promise<Room> =>
    adminApi ? generateWorld(req).then((w) => api.room(w.id)) : call<Room>('POST', '/api/rooms', { body: req }),
  room: (id: string, adminKey?: string): Promise<Room> =>
    adminApi
      ? call<RoomView>('GET', `/api/worlds/${enc(id)}/room`).then((v) => toRoom(id, v))
      : call<Room>('GET', `/api/rooms/${enc(id)}`, { headers: adminKey ? { 'X-Admin-Key': adminKey } : {} }),
  /** Live rooms: the event stream itself carries the history (and resumes with Last-Event-ID). */
  feed: (id: string, after = 0): Promise<FeedItem[]> =>
    adminApi ? Promise.resolve([]) : call<FeedItem[]>('GET', `/api/rooms/${enc(id)}/feed?after=${after}`),
  /** Live rooms: the hints are in the room view. */
  hints: (id: string): Promise<Hint[]> =>
    adminApi
      ? call<RoomView>('GET', `/api/worlds/${enc(id)}/room`).then((v) => (v.hints ?? []).map(toHint))
      : call<Hint[]>('GET', `/api/rooms/${enc(id)}/hints`),
  chat: (id: string, slot: SlotNo, text: string) => call<FeedItem>('POST', `/api/rooms/${enc(id)}/chat`, { body: { slot, text } }),
  setHintStatus: (id: string, hint: string, status: HintStatus) =>
    call<Hint>('POST', `/api/rooms/${enc(id)}/hints/${enc(hint)}`, { body: { status } }),
  streamUrl: (id: string) => (adminApi ? `/api/worlds/${enc(id)}/room/events` : `/api/rooms/${enc(id)}/stream`),
  /** The SSE event name: the server's stream uses the default one, the stub names its entries `feed`. */
  streamEvent: adminApi ? 'message' : 'feed',

  admin: (id: string, key: string) => {
    const h = { 'X-Admin-Key': key };
    const base = `/api/rooms/${enc(id)}/admin`;
    return {
      audit: () => call<AuditEntry[]>('GET', `${base}/audit`, { headers: h }),
      sendItem: (to: SlotNo, item: string, count: number) => call('POST', `${base}/items`, { headers: h, body: { to, item, count } }),
      hint: (slot: SlotNo, item: string) => call<Hint>('POST', `${base}/hints`, { headers: h, body: { slot, item } }),
      release: (slot: SlotNo) => call('POST', `${base}/slots/${slot}/release`, { headers: h }),
      collect: (slot: SlotNo) => call('POST', `${base}/slots/${slot}/collect`, { headers: h }),
      kick: (slot: SlotNo) => call('POST', `${base}/slots/${slot}/kick`, { headers: h }),
      updateSlot: (slot: SlotNo, patch: { name?: string; password?: string }) =>
        call<Slot>('PATCH', `${base}/slots/${slot}`, { headers: h, body: patch }),
      broadcast: (text: string) => call('POST', `${base}/broadcast`, { headers: h, body: { text } }),
      updateRules: (patch: Partial<RoomRules>) => call<RoomRules>('PATCH', `${base}/rules`, { headers: h, body: patch }),
      setState: (state: RoomState) => call('POST', `${base}/state`, { headers: h, body: { state } }),
    };
  },
};
