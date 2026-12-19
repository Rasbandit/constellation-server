import type { Game } from './catalogue';

// Lobbies (`/api/lobbies`): the host sets up seats, players claim one each (an account or a guest
// with a link), pick their own game from the catalogue, set its options and say they are ready;
// then the host generates the multiworld. Every lobby route answers with the lobby view.

/** A seat's game: a catalogue game pinned to a version. */
export interface SeatGame {
  catalogue: string;
  version: string;
  apworld: string;
}

export interface Seat {
  /** 1-based. */
  n: number;
  /** The catalogue game the host fixed for this seat; null for a player's-choice seat. */
  fixed: string | null;
  /** The display name of whoever holds the seat. */
  player: string | null;
  /** The caller holds it. */
  you: boolean;
  game: SeatGame | null;
  /** The game's name as the generator knows it, once its options were read. */
  game_name: string | null;
  /** The connection name; 1 to 16 characters. */
  name: string;
  /** Only what the player set; the rest are the game's defaults. */
  options: Record<string, unknown>;
  ready: boolean;
}

/** What player's-choice seats may pick: `games` null is any catalogue game with a live version. */
export interface LobbyRules {
  games: string[] | null;
}

export interface Lobby {
  /** The lobby's address: 10 characters, a to z and 2 to 7. */
  key: string;
  /** Goes up by one on every change; a response older than the one shown is ignored. */
  rev: number;
  host: string;
  you_host: boolean;
  state: 'open' | 'started';
  /** After generate: the world job; the host's room page is `/rooms/:id`. */
  world: string | null;
  /** Why the last generate failed, or null. */
  error: string | null;
  /** The host locked the options: players cannot change them or unready. */
  options_locked: boolean;
  /** After generate, for every player: where the room is. */
  room?: LobbyRoom | null;
  rules: LobbyRules;
  seats: Seat[];
  /** Only the host gets it. */
  invite_secret?: string;
  /** Only when the caller is a guest without a valid guest key. */
  guest_key?: string;
}

/** `POST /api/lobbies` (signed-in accounts only). */
export interface NewLobby {
  seats: { fixed: string | null }[];
  rules: LobbyRules;
}

/** What every lobby call needs: the lobby's key and the invite secret from the link's fragment. */
export interface LobbyRef {
  key: string;
  secret: string;
}

/** The join link: the secret rides in the fragment, which the browser never sends. */
export const joinPath = (key: string, secret: string) => `/j/${key}#${secret}`;

/** The invite secret in a location hash (`#abc` gives `abc`). */
export const secretFromHash = (hash: string) => (hash.startsWith('#') ? hash.slice(1) : hash);

/**
 * The lobby to show after a response: the incoming one, unless it is older than the one shown
 * (a slow poll must not undo a newer claim). An equal rev is fine.
 */
export function newestLobby(current: Lobby | undefined, incoming: Lobby): Lobby {
  return current && current.key === incoming.key && incoming.rev < current.rev ? current : incoming;
}

const GUEST_KEY = 'constellation.guestKey';

/** The guest key this browser was given (sent as `X-Guest-Key`), if any. */
export function storedGuestKey(): string | null {
  return typeof localStorage === 'undefined' ? null : localStorage.getItem(GUEST_KEY);
}

/** Keeps the guest key a response carries, so later calls are the same guest. */
export function rememberGuestKey(l: { guest_key?: string }): void {
  if (l.guest_key && typeof localStorage !== 'undefined') localStorage.setItem(GUEST_KEY, l.guest_key);
}

export const SEATS_MAX = 30;
export const NAME_MAX = 16;

// ---- Option declarations (`GET /api/lobbies/:key/seats/:n/options`) -------------------------

interface DeclBase {
  key: string;
  label: string;
  help: string;
  /** Shown first; the rest go under "More options". */
  simple: boolean;
}

export type OptionDecl = DeclBase &
  (
    | { kind: 'toggle'; default: boolean }
    | { kind: 'choice'; choices: string[]; default: string }
    | { kind: 'text_choice'; choices: string[]; default: string }
    | { kind: 'range'; min: number; max: number; default: number }
    | { kind: 'named_range'; min: number; max: number; names: Record<string, number>; default: number | string }
    | { kind: 'set'; valid: string[] | null; default: string[] }
    | { kind: 'list'; valid: string[] | null; default: string[] }
    | { kind: 'dict'; valid: string[] | null; default: Record<string, unknown> }
    | { kind: 'text'; default: string }
    | { kind: 'other'; default: unknown }
  );

export type OptionKind = OptionDecl['kind'];

export interface SeatOptions {
  game: string;
  options: OptionDecl[];
}

/**
 * What a form field holds for each kind: a checkbox's boolean, the checked names of a set or
 * list with `valid`, otherwise the text in the field (numbers too, so a half-typed one is kept).
 * `other` holds its JSON value and is never edited.
 */
export type FormValue = boolean | string | string[] | unknown;

/** The value a seat has for an option: what the player set, else the game's default. */
export function chosen(decl: OptionDecl, options: Record<string, unknown>): unknown {
  return Object.prototype.hasOwnProperty.call(options, decl.key) ? options[decl.key] : decl.default;
}

const asStrings = (v: unknown): string[] => (Array.isArray(v) ? v.map(String) : []);

/** A JSON value as the form field shows it. */
export function toForm(decl: OptionDecl, value: unknown): FormValue {
  switch (decl.kind) {
    case 'toggle':
      return value === true;
    case 'choice':
    case 'text_choice':
    case 'text':
      return typeof value === 'string' ? value : value == null ? '' : String(value);
    case 'range':
      return typeof value === 'number' ? String(value) : '';
    case 'named_range':
      if (typeof value === 'number') return String(value);
      if (typeof value === 'string' && value in decl.names) return String(decl.names[value]);
      return typeof value === 'string' ? value : '';
    case 'set':
    case 'list':
      return decl.valid ? asStrings(value) : asStrings(value).join(', ');
    case 'dict':
      return JSON.stringify(value ?? {}, null, 2);
    case 'other':
      return value;
  }
}

export type Parsed = { ok: true; value: unknown } | { ok: false; error: string };

function wholeNumber(text: string, min: number, max: number): Parsed {
  const t = text.trim();
  if (!/^-?\d+$/.test(t)) return { ok: false, error: 'use a whole number' };
  const n = Number(t);
  if (n < min || n > max) return { ok: false, error: `use a number from ${min} to ${max}` };
  return { ok: true, value: n };
}

/** A form field's content as the JSON value the server takes, or why it cannot be. */
export function fromForm(decl: OptionDecl, form: FormValue): Parsed {
  switch (decl.kind) {
    case 'toggle':
      return { ok: true, value: form === true };
    case 'choice': {
      const v = String(form);
      return decl.choices.includes(v) ? { ok: true, value: v } : { ok: false, error: 'pick one of the choices' };
    }
    case 'text_choice': {
      const v = String(form).trim();
      return v === '' ? { ok: false, error: 'pick a choice or type a value' } : { ok: true, value: v };
    }
    case 'text':
      return { ok: true, value: String(form) };
    case 'range':
      return wholeNumber(String(form), decl.min, decl.max);
    case 'named_range': {
      const t = String(form).trim();
      if (t in decl.names) return { ok: true, value: decl.names[t] };
      const lo = Math.min(decl.min, ...Object.values(decl.names));
      const hi = Math.max(decl.max, ...Object.values(decl.names));
      return wholeNumber(t, lo, hi);
    }
    case 'set':
    case 'list': {
      const items = decl.valid
        ? asStrings(form)
        : String(form)
            .split(',')
            .map((s) => s.trim())
            .filter((s) => s !== '');
      return { ok: true, value: decl.kind === 'set' ? [...new Set(items)] : items };
    }
    case 'dict': {
      let v: unknown;
      try {
        v = JSON.parse(String(form).trim() || '{}');
      } catch {
        return { ok: false, error: 'this is not valid JSON' };
      }
      if (typeof v !== 'object' || v === null || Array.isArray(v)) return { ok: false, error: 'use a JSON object, like {"a": 1}' };
      if (decl.valid) {
        const bad = Object.keys(v).filter((k) => !decl.valid!.includes(k));
        if (bad.length > 0) return { ok: false, error: `${bad.join(', ')} cannot be used here` };
      }
      return { ok: true, value: v };
    }
    case 'other':
      return { ok: true, value: form };
  }
}

/** JSON equality for option values (key order of objects counts; the server sends them in one order). */
const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** Every option's form field, from what the seat chose and the defaults. */
export function formValues(decls: OptionDecl[], options: Record<string, unknown>): Record<string, FormValue> {
  return Object.fromEntries(decls.map((d) => [d.key, toForm(d, chosen(d, options))]));
}

/**
 * The `options` to save from the form: only values that differ from the default (`other` is
 * never sent). `errors` names each option the form cannot turn into a value, by its label.
 */
export function optionsToSave(decls: OptionDecl[], form: Record<string, FormValue>): { options: Record<string, unknown>; errors: string[] } {
  const options: Record<string, unknown> = {};
  const errors: string[] = [];
  for (const d of decls) {
    if (d.kind === 'other' || !(d.key in form)) continue;
    const p = fromForm(d, form[d.key]);
    if (!p.ok) errors.push(`${d.label}: ${p.error}`);
    else if (!same(p.value, defaultValue(d))) options[d.key] = p.value;
  }
  return { options, errors };
}

/** An option's default as the form would send it (a named range's default may be a name). */
function defaultValue(d: OptionDecl): unknown {
  if (d.kind === 'named_range' && typeof d.default === 'string' && d.default in d.names) return d.names[d.default];
  return d.default;
}

/** The simple options first, the rest for "More options"; both in declaration order. */
export function splitDecls(decls: OptionDecl[]): { simple: OptionDecl[]; more: OptionDecl[] } {
  return { simple: decls.filter((d) => d.simple), more: decls.filter((d) => !d.simple) };
}

/** Why a connection name cannot be used, or null. */
export function nameProblem(name: string): string | null {
  if (name.trim() === '') return 'The connection name is empty.';
  if (name !== name.trim()) return 'The connection name starts or ends with a space.';
  if ([...name].length > NAME_MAX) return `The connection name is longer than ${NAME_MAX} characters.`;
  return null;
}

// ---- The lobby view ------------------------------------------------------------------------

export const yourSeat = (l: Lobby): Seat | undefined => l.seats.find((s) => s.you);

/** Whether the caller may claim seat `s`: the lobby is open, the seat free, and they hold none. */
export function canClaim(l: Lobby, s: Seat): boolean {
  return l.state === 'open' && s.player === null && !yourSeat(l);
}

/** A seat's game in a few words: "Starfall Keep 1.2.0". */
export function seatGameLabel(s: Seat): string | null {
  return s.game ? `${s.game.catalogue} ${s.game.version}` : null;
}

/** A key that changes when a seat's game does. */
export function seatGameKey(s: Seat): string {
  return s.game ? `${s.game.catalogue}:${s.game.version}` : '';
}

/** What stops the host from generating, in plain words; empty when it can. */
export function generateBlockers(l: Lobby): string[] {
  if (l.state !== 'open') return ['The multiworld was already made.'];
  const list = (ns: number[]) => (ns.length === 1 ? `Seat ${ns[0]}` : `Seats ${ns.slice(0, -1).join(', ')} and ${ns[ns.length - 1]}`);
  const out: string[] = [];
  const free = l.seats.filter((s) => s.player === null).map((s) => s.n);
  const noGame = l.seats.filter((s) => s.player !== null && !s.game).map((s) => s.n);
  const notReady = l.seats.filter((s) => s.player !== null && s.game && !s.ready).map((s) => s.n);
  if (free.length) out.push(`${list(free)} ${free.length === 1 ? 'has' : 'have'} no player yet.`);
  if (noGame.length) out.push(`${list(noGame)} ${noGame.length === 1 ? 'has' : 'have'} no game picked.`);
  if (notReady.length) out.push(`${list(notReady)} ${notReady.length === 1 ? 'is' : 'are'} not ready.`);
  return out;
}

/** Catalogue games a player's-choice seat may pick under the lobby's rules (names match ignoring case). */
export function allowedGames<G extends Pick<Game, 'name'>>(games: G[], rules: LobbyRules): G[] {
  if (rules.games === null) return games;
  const ok = new Set(rules.games.map((g) => g.toLowerCase()));
  return games.filter((g) => ok.has(g.name.toLowerCase()));
}

// ---- Starting a lobby ----------------------------------------------------------------------

/** The new-lobby form: each seat player's-choice, or fixed to a catalogue game (`''` until one is picked). */
export interface LobbyDraft {
  seats: { fixed: boolean; game: string }[];
  /** `any`: any catalogue game with a live version; `list`: only `games`. */
  limit: 'any' | 'list';
  games: string[];
}

/** The draft with `count` seats, keeping the seats it had. */
export function resizeDraft(d: LobbyDraft, count: number): LobbyDraft {
  const n = Math.max(1, Math.min(SEATS_MAX, Math.floor(count) || 1));
  const seats = d.seats.slice(0, n);
  while (seats.length < n) seats.push({ fixed: false, game: '' });
  return { ...d, seats };
}

/** What is missing before the lobby can be made; empty when it can. */
export function draftProblems(d: LobbyDraft): string[] {
  const out: string[] = [];
  const unpicked = d.seats.flatMap((s, i) => (s.fixed && !s.game ? [i + 1] : []));
  if (unpicked.length) out.push(`Pick a game for seat ${unpicked.join(', ')}, or let the player choose.`);
  if (d.limit === 'list' && d.seats.some((s) => !s.fixed) && d.games.length === 0) out.push('Pick at least one game the players may choose from.');
  return out;
}

export function draftToRequest(d: LobbyDraft): NewLobby {
  return {
    seats: d.seats.map((s) => ({ fixed: s.fixed ? s.game : null })),
    rules: { games: d.limit === 'list' ? [...d.games] : null },
  };
}

// ---- After generate ------------------------------------------------------------------------

/** A started lobby's room as every player sees it: its generation, and its address once it runs. */
export interface LobbyRoom {
  status: WorldStatus['status'];
  error?: string | null;
  room_key?: string;
  address?: string;
}

/** `GET /api/worlds/:id` (crates/server/src/worlds.rs). */
export interface WorldStatus {
  id: string;
  /** `stalled`: its server stopped checking in for a while; it may come back, so keep waiting. */
  status: 'queued' | 'running' | 'stalled' | 'done' | 'failed';
  error?: string;
  seed_name?: string;
  room_key?: string;
  address?: string;
}

/** Where a generated world is: still being made, hosted as a room, or failed. */
export function worldPhase(s: Pick<WorldStatus, 'status' | 'room_key' | 'address'> | null | undefined): 'waiting' | 'ready' | 'failed' {
  if (!s) return 'waiting';
  if (s.status === 'failed') return 'failed';
  return s.room_key && s.address ? 'ready' : 'waiting';
}
