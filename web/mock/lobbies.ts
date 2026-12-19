import { liveVersion } from '../src/api/catalogue';
import type { Lobby, LobbyRules, NewLobby, OptionDecl, Seat, SeatOptions, WorldStatus } from '../src/api/lobby';
import { catalogue, STUB_USER } from './games';
import { NotFound, store } from './store';

// Stub of the lobby API (`/api/lobbies`). Same paths and shapes as the server; it takes the
// happy path. A lobby is addressed by its key and every call after create needs its invite
// secret (a missing or wrong one is a 404). The caller is the stub account `you`, unless the
// request carries X-Guest-Key: then it is that guest. A guest's first claim (name required)
// answers with a new `guest_key`. Each game declares the same demo options, one of every kind.
// Generate makes a demo room (its world id is the room id), and `GET /api/worlds/:id` answers
// for it so the lobby page polls it as it would on the server.

class HttpErr extends Error {
  constructor(
    public status: number,
    msg: string,
  ) {
    super(msg);
  }
}
const conflict = (m: string) => new HttpErr(409, m);

/** Who calls: the invite secret and guest key headers, when sent. */
export interface Caller {
  secret?: string;
  guestKey?: string;
}

const ACCOUNT = `acct:${STUB_USER}`;

interface StoredSeat extends Omit<Seat, 'you' | 'player'> {
  /** Who holds it: `acct:name` or `guest:key`. */
  holder: string | null;
  player: string | null;
}

interface Stored {
  key: string;
  secret: string;
  rev: number;
  host: string;
  state: 'open' | 'started';
  world: string | null;
  error: string | null;
  locked: boolean;
  rules: LobbyRules;
  seats: StoredSeat[];
}

const lobbies = new Map<string, Stored>();
/** Guest keys this stub gave out. */
const guestKeys = new Set<string>();

/** The lobby the stub starts with: you host it, two other players sit in it, one seat is free. */
export const SEEDED_LOBBY = 'seedlobby2';
export const SEEDED_SECRET = 'seeded-invite-secret';

const KEY_CHARS = 'abcdefghijklmnopqrstuvwxyz234567';
const random = (n: number, chars: string) => Array.from({ length: n }, () => chars[Math.floor(Math.random() * chars.length)]).join('');
const newKey = () => random(10, KEY_CHARS);
const newSecret = () => random(26, KEY_CHARS);

/** The demo options every game declares: one of each kind. */
export function demoOptions(game: string): OptionDecl[] {
  return [
    { key: 'goal', label: 'Goal', help: `What you must do to finish ${game}.`, simple: true, kind: 'choice', choices: ['beat_the_boss', 'collect_stars', 'both'], default: 'beat_the_boss' },
    { key: 'death_link', label: 'Death link', help: 'When you die, everyone dies.', simple: true, kind: 'toggle', default: false },
    { key: 'difficulty', label: 'Difficulty', help: '', simple: true, kind: 'named_range', min: 1, max: 10, names: { easy: 2, normal: 5, hard: 8 }, default: 5 },
    { key: 'star_count', label: 'Stars needed', help: 'How many stars open the last door.', simple: true, kind: 'range', min: 1, max: 50, default: 20 },
    { key: 'starting_weapon', label: 'Starting weapon', help: 'Pick one, or type the name of any weapon.', simple: false, kind: 'text_choice', choices: ['sword', 'bow', 'wand'], default: 'sword' },
    { key: 'start_inventory_names', label: 'Extra items at the start', help: '', simple: false, kind: 'list', valid: null, default: [] },
    { key: 'shuffled_areas', label: 'Shuffled areas', help: '', simple: false, kind: 'set', valid: ['Caves', 'Forest', 'Tower', 'Docks'], default: ['Caves', 'Forest'] },
    { key: 'excluded_checks', label: 'Places never to hold anything important', help: '', simple: false, kind: 'set', valid: null, default: [] },
    { key: 'item_weights', label: 'Item weights', help: 'How often each kind of filler shows up.', simple: false, kind: 'dict', valid: ['coins', 'hearts', 'arrows'], default: { coins: 3, hearts: 1 } },
    { key: 'player_title', label: 'Title', help: 'Shown next to your name in the game.', simple: false, kind: 'text', default: '' },
    { key: 'plando_items', label: 'Placed items', help: '', simple: false, kind: 'other', default: [] },
  ];
}

function seed() {
  const seats: Stored['seats'] = [
    { n: 1, fixed: null, holder: 'acct:kestrel', player: 'kestrel', game: game('Starfall Keep'), game_name: 'Starfall Keep', name: 'Kestrel', options: { goal: 'both' }, ready: true },
    { n: 2, fixed: 'Tidewater Farm', holder: 'acct:juniper', player: 'juniper', game: game('Tidewater Farm'), game_name: 'Tidewater Farm', name: 'Juniper', options: {}, ready: true },
    { n: 3, fixed: null, holder: null, player: null, game: null, game_name: null, name: '', options: {}, ready: false },
  ];
  lobbies.set(SEEDED_LOBBY, { key: SEEDED_LOBBY, secret: SEEDED_SECRET, rev: 1, host: STUB_USER, state: 'open', world: null, error: null, locked: false, rules: { games: null }, seats });
}

/** A catalogue game pinned to its newest live version; 400 naming it when it has none. */
function game(name: string): { catalogue: string; version: string; apworld: string } {
  const page = catalogue.page(name);
  const live = liveVersion(page);
  if (!live) throw new HttpErr(400, `${name} has no live version`);
  return { catalogue: page.name, version: live.version, apworld: live.apworld };
}

const who = (c: Caller) => (c.guestKey ? `guest:${c.guestKey}` : ACCOUNT);
const isHost = (c: Caller) => who(c) === ACCOUNT;

function view(s: Stored, c: Caller, extra: { guest_key?: string } = {}): Lobby {
  const room = s.world ? lobbyStub.world(s.world) : undefined;
  const me = who(c);
  const seats = s.seats.map(({ holder, ...x }) => ({ ...x, you: holder !== null && holder === me }));
  const { secret, locked, ...rest } = s;
  return {
    ...rest,
    options_locked: locked,
    ...(room ? { room } : {}),
    rules: { ...s.rules },
    you_host: isHost(c),
    seats,
    ...(isHost(c) ? { invite_secret: secret } : {}),
    ...extra,
  };
}

/** A lobby by key; a missing lobby and a wrong secret look the same. */
function get(c: Caller, key: string): Stored {
  const l = lobbies.get(key);
  if (!l || l.secret !== c.secret) throw new NotFound('no such lobby');
  return l;
}

/** Every change goes up one revision. */
function changed(l: Stored, c: Caller, extra?: { guest_key?: string }): Lobby {
  l.rev += 1;
  return view(l, c, extra);
}

function seat(l: Stored, n: number) {
  const s = l.seats.find((x) => x.n === n);
  if (!s) throw new NotFound('no such seat');
  return s;
}

function held(l: Stored, c: Caller, n: number) {
  const s = seat(l, n);
  if (s.holder === null || s.holder !== who(c)) throw new HttpErr(403, 'that is not your seat');
  return s;
}

const open = (l: Stored) => {
  if (l.state !== 'open') throw conflict('the lobby has started');
};

function checkValue(d: OptionDecl, v: unknown): string | null {
  const strings = (x: unknown) => Array.isArray(x) && x.every((y) => typeof y === 'string');
  switch (d.kind) {
    case 'toggle':
      return typeof v === 'boolean' ? null : 'needs true or false';
    case 'choice':
      return typeof v === 'string' && d.choices.includes(v) ? null : `is not one of ${d.choices.join(', ')}`;
    case 'text_choice':
    case 'text':
      return typeof v === 'string' ? null : 'needs text';
    case 'range':
      return Number.isInteger(v) && (v as number) >= d.min && (v as number) <= d.max ? null : `needs a number from ${d.min} to ${d.max}`;
    case 'named_range':
      if (typeof v === 'string') return v in d.names ? null : 'is not one of its names';
      return Number.isInteger(v) ? null : 'needs a number';
    case 'set':
    case 'list':
      if (!strings(v)) return 'needs a list of names';
      if (d.valid && (v as string[]).some((x) => !d.valid!.includes(x))) return `takes only ${d.valid.join(', ')}`;
      if (d.kind === 'set' && new Set(v as string[]).size !== (v as string[]).length) return 'has a name twice';
      return null;
    case 'dict':
      if (typeof v !== 'object' || v === null || Array.isArray(v)) return 'needs an object';
      return d.valid && Object.keys(v).some((k) => !d.valid!.includes(k)) ? `takes only ${d.valid.join(', ')}` : null;
    case 'other':
      return 'cannot be set here';
  }
}

export const lobbyStub = {
  create(req: Partial<NewLobby>): Lobby {
    const seats = req.seats ?? [];
    if (seats.length < 1 || seats.length > 30) throw new HttpErr(400, 'a lobby has 1 to 30 seats');
    const rules: LobbyRules = { games: req.rules?.games ?? null };
    for (const g of rules.games ?? []) game(g);
    const l: Stored = {
      key: newKey(),
      secret: newSecret(),
      rev: 1,
      host: STUB_USER,
      state: 'open',
      world: null,
      error: null,
      locked: false,
      rules,
      seats: seats.map((s, i) => {
        const fixed = s.fixed ? game(s.fixed) : null;
        const name = fixed?.catalogue ?? null;
        return { n: i + 1, fixed: name, holder: null, player: null, game: fixed, game_name: name, name: '', options: {}, ready: false };
      }),
    };
    lobbies.set(l.key, l);
    return view(l, {});
  },
  get: (c: Caller, key: string) => view(get(c, key), c),
  claim(caller: Caller, key: string, n: number, body: { name?: string }): Lobby {
    const l = get(caller, key);
    open(l);
    // A guest whose key this stub did not give out gets a new one, and must send a name.
    const fresh = caller.guestKey !== undefined && !guestKeys.has(caller.guestKey);
    const guestKey = fresh ? newKey() + newKey() : undefined;
    const c: Caller = guestKey ? { ...caller, guestKey } : caller;
    const guest = c.guestKey !== undefined;
    const s = seat(l, n);
    if (s.holder !== null) throw conflict('that seat is taken');
    if (l.seats.some((x) => x.holder === who(c))) throw conflict('you already hold a seat in this lobby');
    if (guest && body.name === undefined) throw new HttpErr(400, 'a guest needs a name');
    const name = (body.name ?? STUB_USER).trim();
    if (name === '' || [...name].length > 16) throw new HttpErr(400, 'the name must be 1 to 16 characters');
    if (guestKey) guestKeys.add(guestKey);
    Object.assign(s, { holder: who(c), player: name, name, options: {}, ready: false });
    return changed(l, c, guestKey ? { guest_key: guestKey } : undefined);
  },
  leave(c: Caller, key: string, n: number): Lobby {
    const l = get(c, key);
    open(l);
    const s = seat(l, n);
    if (s.holder !== who(c) && !isHost(c)) throw new HttpErr(403, 'only the seat holder or the host can free a seat');
    Object.assign(s, { holder: null, player: null, name: '', options: {}, ready: false });
    if (s.fixed === null) Object.assign(s, { game: null, game_name: null });
    return changed(l, c);
  },
  setGame(c: Caller, key: string, n: number, body: { catalogue?: string }): Lobby {
    const l = get(c, key);
    open(l);
    const s = held(l, c, n);
    if (s.fixed !== null) throw conflict('the host fixed this seat’s game');
    if (s.ready) throw conflict('unready first');
    if (l.locked) throw conflict('the options are locked');
    if (!body.catalogue) throw new HttpErr(400, 'expected {"catalogue": name}');
    if (l.rules.games && !l.rules.games.some((g) => g.toLowerCase() === body.catalogue!.toLowerCase())) throw new HttpErr(403, 'this lobby does not allow that game');
    const g = game(body.catalogue);
    Object.assign(s, { game: g, game_name: g.catalogue, options: {} });
    return changed(l, c);
  },
  options(c: Caller, key: string, n: number): SeatOptions {
    const s = seat(get(c, key), n);
    if (!s.game || !s.game_name) throw conflict('this seat has no game yet');
    return { game: s.game_name, options: demoOptions(s.game_name) };
  },
  saveOptions(c: Caller, key: string, n: number, body: { name?: string; options?: Record<string, unknown> }): Lobby {
    const l = get(c, key);
    open(l);
    const s = isHost(c) && seat(l, n).holder !== null ? seat(l, n) : held(l, c, n);
    if (s.ready) throw conflict('unready first');
    if (l.locked && !isHost(c)) throw conflict('the options are locked');
    const name = body.name ?? s.name;
    if (name.trim() === '' || [...name].length > 16) throw new HttpErr(400, 'the connection name must be 1 to 16 characters');
    const decls = s.game_name ? demoOptions(s.game_name) : [];
    const options: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(body.options ?? {})) {
      const d = decls.find((x) => x.key === k);
      if (!d) throw new HttpErr(400, `${k}: unknown option`);
      const bad = checkValue(d, v);
      if (bad) throw new HttpErr(400, `${d.label}: ${bad}`);
      if (JSON.stringify(v) !== JSON.stringify(d.default)) options[k] = v;
    }
    Object.assign(s, { name, options });
    return changed(l, c);
  },
  ready(c: Caller, key: string, n: number): Lobby {
    const l = get(c, key);
    open(l);
    const s = held(l, c, n);
    if (!s.game) throw conflict('pick a game first');
    s.ready = true;
    return changed(l, c);
  },
  unready(c: Caller, key: string, n: number): Lobby {
    const l = get(c, key);
    open(l);
    const s = held(l, c, n);
    if (l.locked) throw conflict('the options are locked');
    s.ready = false;
    return changed(l, c);
  },
  /** Host only. Unlocking makes every seat not ready. */
  setLocked(c: Caller, key: string, locked: boolean): Lobby {
    const l = get(c, key);
    if (!isHost(c)) throw new HttpErr(403, 'only the host can do that');
    open(l);
    l.locked = locked;
    if (!locked) for (const s of l.seats) s.ready = false;
    return changed(l, c);
  },
  generate(c: Caller, key: string): Lobby {
    const l = get(c, key);
    if (!isHost(c)) throw new HttpErr(403, 'only the host can generate');
    open(l);
    if (l.seats.some((s) => !s.holder || !s.game || !s.ready)) throw conflict('every seat needs a player with a game who is ready');
    const room = store.createRoom({
      name: `Lobby ${l.key}`,
      apworlds: [],
      manifest: null,
      players: l.seats.map((s) => ({ id: `${l.key}-${s.n}`, fileName: null, name: s.name, game: s.game_name ?? '' })),
      rules: { hintCostPct: 10, releaseMode: 'goal', collectMode: 'goal', password: '', spoilerLog: true },
    });
    l.state = 'started';
    l.world = room.id;
    return changed(l, c);
  },
  /** `GET /api/worlds/:id` for a room made from a lobby. */
  world(id: string): WorldStatus {
    const r = store.room(id);
    if (r.state === 'generating') return { id, status: 'running' };
    return { id, status: 'done', seed_name: r.seed, room_key: r.id, address: r.address };
  },
};

seed();
