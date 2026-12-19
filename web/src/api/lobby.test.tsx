import 'fake-indexeddb/auto';
import { renderToString } from 'react-dom/server';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { HostBox, LobbyView, OptionsForm, SeatForm, SeatTable, WorldState } from '../pages/LobbyPage';
import { RulesForm, SeatRows } from '../pages/NewLobby';
import { getGuestKey } from '../lib/guestKey';
import { api, liveGames } from './client';
import {
  allowedGames,
  canClaim,
  joinPath,
  newestLobby,
  secretFromHash,
  draftProblems,
  draftToRequest,
  formValues,
  fromForm,
  generateBlockers,
  nameProblem,
  optionsToSave,
  resizeDraft,
  seatGameLabel,
  splitDecls,
  toForm,
  worldPhase,
  type Lobby,
  type LobbyDraft,
  type OptionDecl,
  type Seat,
} from './lobby';

afterEach(() => vi.unstubAllGlobals());

function server(...replies: unknown[]) {
  const calls: { method: string; path: string; body?: unknown; headers: Record<string, string> }[] = [];
  vi.stubGlobal('fetch', async (path: string, init: RequestInit = {}) => {
    const { 'Content-Type': _type, ...headers } = (init.headers ?? {}) as Record<string, string>;
    calls.push({ method: init.method ?? 'GET', path, body: init.body ? JSON.parse(String(init.body)) : undefined, headers });
    return new Response(JSON.stringify(replies.shift() ?? {}), { status: 200 });
  });
  return calls;
}

const html = (node: JSX.Element) => renderToString(<MemoryRouter>{node}</MemoryRouter>);
const base = { label: 'Opt', help: '', simple: true };
const decl = <D extends Omit<OptionDecl, 'label' | 'help' | 'simple'>>(d: D) => ({ ...base, ...d }) as OptionDecl;

const toggle = decl({ key: 't', kind: 'toggle', default: false });
const choice = decl({ key: 'c', kind: 'choice', choices: ['a', 'b'], default: 'a' });
const textChoice = decl({ key: 'tc', kind: 'text_choice', choices: ['a', 'b'], default: 'a' });
const range = decl({ key: 'r', kind: 'range', min: 1, max: 10, default: 5 });
const named = decl({ key: 'nr', kind: 'named_range', min: 1, max: 10, names: { easy: 2, off: 0 }, default: 'easy' });
const setValid = decl({ key: 'sv', kind: 'set', valid: ['x', 'y', 'z'], default: ['x'] });
const setFree = decl({ key: 'sf', kind: 'set', valid: null, default: [] });
const listFree = decl({ key: 'lf', kind: 'list', valid: null, default: [] });
const listValid = decl({ key: 'lv', kind: 'list', valid: ['x', 'y'], default: [] });
const dict = decl({ key: 'd', kind: 'dict', valid: ['coins', 'hearts'], default: { coins: 1 } });
const text = decl({ key: 'tx', kind: 'text', default: '' });
const other = decl({ key: 'o', kind: 'other', default: [{ a: 1 }] });
const every = [toggle, choice, textChoice, range, named, setValid, setFree, listFree, listValid, dict, text, other];

describe('option declarations: form value and JSON', () => {
  it('turns every kind into its form field and back', () => {
    const roundTrip: [OptionDecl, unknown][] = [
      [toggle, true],
      [choice, 'b'],
      [textChoice, 'my own'],
      [range, 7],
      [named, 9],
      [setValid, ['y', 'z']],
      [setFree, ['p', 'q']],
      [listFree, ['p', 'p']],
      [listValid, ['x']],
      [dict, { hearts: 2 }],
      [text, 'hi'],
      [other, { any: 'thing' }],
    ];
    for (const [d, v] of roundTrip) expect(fromForm(d, toForm(d, v))).toEqual({ ok: true, value: v });
  });

  it('shows numbers and free lists as text, and a named value as its number', () => {
    expect(toForm(range, 7)).toBe('7');
    expect(toForm(named, 'easy')).toBe('2');
    expect(toForm(setFree, ['p', 'q'])).toBe('p, q');
    expect(toForm(setValid, ['y'])).toEqual(['y']);
    expect(toForm(dict, { coins: 1 })).toBe('{\n  "coins": 1\n}');
  });

  it('refuses what the server would refuse, with a reason', () => {
    expect(fromForm(range, '11')).toEqual({ ok: false, error: 'use a number from 1 to 10' });
    expect(fromForm(range, '2.5').ok).toBe(false);
    expect(fromForm(range, '').ok).toBe(false);
    expect(fromForm(choice, 'c').ok).toBe(false);
    expect(fromForm(textChoice, '  ').ok).toBe(false);
    expect(fromForm(dict, '{oops').ok).toBe(false);
    expect(fromForm(dict, '[1]').ok).toBe(false);
    expect(fromForm(dict, '{"gems": 1}')).toEqual({ ok: false, error: 'gems cannot be used here' });
  });

  it('accepts a named range by name or by a number its names allow, and trims free lists', () => {
    expect(fromForm(named, 'easy')).toEqual({ ok: true, value: 2 });
    expect(fromForm(named, '0')).toEqual({ ok: true, value: 0 });
    expect(fromForm(setFree, ' p, q,, p ')).toEqual({ ok: true, value: ['p', 'q'] });
    expect(fromForm(listFree, ' p, q,, p ')).toEqual({ ok: true, value: ['p', 'q', 'p'] });
  });

  it('saves only what differs from the default, never `other`, and names the broken fields', () => {
    const form = formValues(every, { c: 'b', nr: 2 });
    expect(optionsToSave(every, form)).toEqual({ options: { c: 'b' }, errors: [] });
    expect(optionsToSave([range, other], { r: '50', o: 'x' })).toEqual({ options: {}, errors: ['Opt: use a number from 1 to 10'] });
  });

  it('puts simple options first and the rest under more', () => {
    const { simple, more } = splitDecls([{ ...range, simple: false }, toggle]);
    expect(simple.map((d) => d.key)).toEqual(['t']);
    expect(more.map((d) => d.key)).toEqual(['r']);
  });

  it('checks the connection name', () => {
    expect(nameProblem('Kestrel')).toBeNull();
    expect(nameProblem('')).toMatch(/empty/);
    expect(nameProblem(' Kes')).toMatch(/space/);
    expect(nameProblem('x'.repeat(17))).toMatch(/16/);
  });
});

const seat = (n: number, extra: Partial<Seat> = {}): Seat => ({
  n,
  fixed: null,
  player: null,
  you: false,
  game: null,
  game_name: null,
  name: '',
  options: {},
  ready: false,
  ...extra,
});
const sk = { catalogue: 'Starfall Keep', version: '1.2.0', apworld: 'a1' };
const lobby = (seats: Seat[], extra: Partial<Lobby> = {}): Lobby => ({
  key: 'abcde23456',
  rev: 1,
  host: 'you',
  you_host: true,
  state: 'open',
  world: null,
  error: null,
  options_locked: false,
  rules: { games: null },
  seats,
  ...extra,
});
const readySeat = (n: number, player: string) => seat(n, { player, game: sk, game_name: 'Starfall Keep', name: player, ready: true });

describe('stale lobby answers', () => {
  const at = (rev: number, extra: Partial<Lobby> = {}) => lobby([seat(1)], { rev, ...extra });

  it('ignores an older answer that arrives after a newer one', () => {
    const claimed = at(5, { seats: [seat(1, { player: 'you', you: true })] });
    const slowPoll = at(4);
    expect(newestLobby(claimed, slowPoll)).toBe(claimed);
  });

  it('takes a newer or equal rev, the first answer, and any answer for another lobby', () => {
    const shown = at(5);
    expect(newestLobby(shown, at(6))).toEqual(at(6));
    expect(newestLobby(shown, at(5, { error: 'x' })).error).toBe('x');
    expect(newestLobby(undefined, at(1))).toEqual(at(1));
    expect(newestLobby(shown, { ...at(1), key: 'zzzzz22222' }).key).toBe('zzzzz22222');
  });
});

describe('the lobby view', () => {
  it('lets you claim a free seat only while you hold none and the lobby is open', () => {
    const l = lobby([seat(1), readySeat(2, 'kes')]);
    expect(canClaim(l, l.seats[0])).toBe(true);
    expect(canClaim(l, l.seats[1])).toBe(false);
    const mine = lobby([seat(1), seat(2, { player: 'you', you: true })]);
    expect(canClaim(mine, mine.seats[0])).toBe(false);
    expect(canClaim({ ...l, state: 'started' }, l.seats[0])).toBe(false);
  });

  it('says what stops the host from generating', () => {
    const l = lobby([seat(1), seat(2, { player: 'a' }), seat(3, { player: 'b', game: sk }), seat(4, { player: 'c', game: sk }), readySeat(5, 'd')]);
    expect(generateBlockers(l)).toEqual(['Seat 1 has no player yet.', 'Seat 2 has no game picked.', 'Seats 3 and 4 are not ready.']);
    expect(generateBlockers(lobby([readySeat(1, 'a'), readySeat(2, 'b')]))).toEqual([]);
    expect(generateBlockers(lobby([readySeat(1, 'a')], { state: 'started' }))).toHaveLength(1);
  });

  it('names a seat game by catalogue and version', () => {
    expect(seatGameLabel(seat(1, { game: sk }))).toBe('Starfall Keep 1.2.0');
    expect(seatGameLabel(seat(1))).toBeNull();
  });

  it('filters catalogue games by the lobby rules, ignoring case', () => {
    const games = ['Starfall Keep', 'Tidewater Farm'].map((name) => ({ name }));
    expect(allowedGames(games, { games: null })).toHaveLength(2);
    expect(allowedGames(games, { games: ['starfall keep'] }).map((g) => g.name)).toEqual(['Starfall Keep']);
  });

  it('knows when a started lobby’s room is up', () => {
    expect(worldPhase(undefined)).toBe('waiting');
    expect(worldPhase({ status: 'done' })).toBe('waiting');
    expect(worldPhase({ status: 'done', room_key: 'k', address: 'h:1/k' })).toBe('ready');
    expect(worldPhase({ status: 'failed'})).toBe('failed');
  });
});

describe('starting a lobby', () => {
  const draft = (extra: Partial<LobbyDraft> = {}): LobbyDraft => ({ ...resizeDraft({ seats: [], limit: 'any', games: [] }, 2), ...extra });

  it('grows and shrinks the seats, within 1 to 30', () => {
    const d = draft({ seats: [{ fixed: true, game: 'A' }, { fixed: false, game: '' }] });
    expect(resizeDraft(d, 3).seats).toEqual([...d.seats, { fixed: false, game: '' }]);
    expect(resizeDraft(d, 0).seats).toHaveLength(1);
    expect(resizeDraft(d, 99).seats).toHaveLength(30);
  });

  it('asks for a game on fixed seats and on a limited list', () => {
    expect(draftProblems(draft())).toEqual([]);
    expect(draftProblems(draft({ seats: [{ fixed: true, game: '' }] }))[0]).toMatch(/seat 1/);
    expect(draftProblems(draft({ limit: 'list' }))[0]).toMatch(/at least one game/);
  });

  it('builds the request the server takes', () => {
    const d = draft({ seats: [{ fixed: true, game: 'A' }, { fixed: false, game: 'ignored' }], limit: 'list', games: ['B'] });
    expect(draftToRequest(d)).toEqual({ seats: [{ fixed: 'A' }, { fixed: null }], rules: { games: ['B'] } });
    expect(draftToRequest(draft()).rules).toEqual({ games: null });
  });

  it('shows a game picker only for fixed seats, and the list only when limited', () => {
    const games = [{ name: 'Starfall Keep', description: '', created_by: 'x', approved: true, review_flags: [] }];
    const d = draft({ seats: [{ fixed: true, game: '' }, { fixed: false, game: '' }] });
    expect(html(<SeatRows draft={d} games={games} onChange={() => undefined} />).match(/<select/g)).toHaveLength(1);
    expect(html(<RulesForm draft={d} games={games} onChange={() => undefined} />)).not.toContain('Starfall Keep');
    expect(html(<RulesForm draft={{ ...d, limit: 'list' }} games={games} onChange={() => undefined} />)).toContain('Starfall Keep');
  });
});

describe('the lobby api calls', () => {
  const ref = { key: 'abcde23456', secret: 'sh' };
  const at = '/api/lobbies/abcde23456';
  const secret = { 'X-Invite-Secret': 'sh' };

  it('calls every lobby route with the right method, path, body and invite secret', async () => {
    const calls = server();
    await api.lobby.create({ seats: [{ fixed: null }], rules: { games: null } });
    await api.lobby.get(ref);
    await api.lobby.claim(ref, 2);
    await api.lobby.claim(ref, 2, 'Kes');
    await api.lobby.leave(ref, 2);
    await api.lobby.setGame(ref, 2, 'Starfall Keep');
    await api.lobby.options(ref, 2);
    await api.lobby.saveOptions(ref, 2, 'Kes', { goal: 'b' });
    await api.lobby.ready(ref, 2);
    await api.lobby.unready(ref, 2);
    await api.lobby.lock(ref);
    await api.lobby.unlock(ref);
    await api.lobby.generate(ref);
    await api.world('w1');
    const route = (method: string, path: string, body?: unknown) => ({ method, path: at + path, body, headers: secret });
    expect(calls).toEqual([
      { method: 'POST', path: '/api/lobbies', body: { seats: [{ fixed: null }], rules: { games: null } }, headers: {} },
      route('GET', ''),
      route('POST', '/seats/2/claim'),
      route('POST', '/seats/2/claim', { name: 'Kes' }),
      route('POST', '/seats/2/leave'),
      route('PUT', '/seats/2/game', { catalogue: 'Starfall Keep' }),
      route('GET', '/seats/2/options'),
      route('PUT', '/seats/2/options', { name: 'Kes', options: { goal: 'b' } }),
      route('POST', '/seats/2/ready'),
      route('POST', '/seats/2/unready'),
      route('POST', '/lock'),
      route('POST', '/unlock'),
      route('POST', '/generate'),
      { method: 'GET', path: '/api/worlds/w1', body: undefined, headers: {} },
    ]);
  });

  it('keeps the guest key a claim hands out in IndexedDB and sends it on every later call', async () => {
    const used: string[] = [];
    const local = { getItem: (k: string) => (used.push(k), null), setItem: (k: string) => void used.push(k) };
    vi.stubGlobal('localStorage', local);
    const calls = server({ ...lobby([seat(1)]), guest_key: 'g-123' }, lobby([seat(1)]));
    expect(await getGuestKey()).toBeNull();
    await api.lobby.claim(ref, 1, 'Kes');
    expect(await getGuestKey()).toBe('g-123');
    await api.lobby.get(ref);
    expect(calls[0].headers).toEqual(secret);
    expect(calls[1].headers).toEqual({ ...secret, 'X-Guest-Key': 'g-123' });
    expect(used).toEqual([]);
  });

  it('sends a second quick claim with the guest key the first one brings back', async () => {
    await new Promise((done) => {
      const req = indexedDB.deleteDatabase('constellation');
      req.onsuccess = req.onerror = req.onblocked = () => done(undefined);
    });
    const calls = server({ ...lobby([seat(1), seat(2)]), guest_key: 'g-one' }, lobby([seat(1), seat(2)]));
    await Promise.all([api.lobby.claim(ref, 1, 'Kes'), api.lobby.claim(ref, 2, 'Kes')]);
    expect(calls[0].headers).toEqual(secret);
    expect(calls[1].headers).toEqual({ ...secret, 'X-Guest-Key': 'g-one' });
    expect(await getGuestKey()).toBe('g-one');
  });

  it('builds the join link with the secret in the fragment and reads it back', () => {
    expect(joinPath('abcde23456', 'sh')).toBe('/j/abcde23456#sh');
    expect(secretFromHash('#sh')).toBe('sh');
    expect(secretFromHash('')).toBe('');
  });

  it('lists only catalogue games with a live version', async () => {
    const v = (state: string) => ({ version: '1', note: '', apworld: 'a', generator: 'g', state, error: null, scan: [] });
    server(
      { items: [{ name: 'A', description: '', created_by: 'x' }, { name: 'B', description: '', created_by: 'x' }], next: null },
      { name: 'A', versions: [v('live')] },
      { name: 'B', versions: [v('checking')] },
    );
    expect((await liveGames()).map((g) => g.name)).toEqual(['A']);
  });
});

describe('the lobby page', () => {
  const act = () => Promise.resolve(true);

  it('shows Claim on free seats only', () => {
    const out = html(<SeatTable lobby={lobby([seat(1), readySeat(2, 'kes')])} act={act} />);
    expect(out.match(/>Claim</g)).toHaveLength(1);
    expect(out).toContain('Starfall Keep 1.2.0');
    expect(out).toContain('Ready');
  });

  it('offers Leave on your seat and no Claim once you hold one', () => {
    const out = html(<SeatTable lobby={lobby([seat(1), seat(2, { player: 'you', you: true, name: 'you' })])} act={act} />);
    expect(out).not.toContain('>Claim<');
    expect(out).toContain('Leave seat');
  });

  it('locks your seat while you are ready and says how to change things', () => {
    const mine = { ...readySeat(1, 'you'), you: true };
    const out = html(<SeatForm lobby={lobby([mine])} seat={mine} games={[]} decls={[toggle, range]} act={act} />);
    expect(out).toMatch(/<fieldset[^>]*disabled/);
    expect(out).toContain('Unready to change things');
    expect(out).toContain('>Unready<');
    expect(out).not.toContain('>Ready<');
  });

  it('lets you edit your seat when not ready', () => {
    const mine = seat(1, { player: 'you', you: true, name: 'you', game: sk, game_name: 'Starfall Keep' });
    const out = html(<SeatForm lobby={lobby([mine])} seat={mine} games={[]} decls={[toggle]} act={act} />);
    expect(out).not.toMatch(/<fieldset[^>]*disabled/);
    expect(out).toContain('>Ready<');
    expect(out).toContain('Connection name');
  });

  it('draws a field for every kind, with the rest under More options', () => {
    const decls = every.map((d, i) => ({ ...d, label: `L${i}`, simple: i < 3 }));
    const out = html(<OptionsForm decls={decls} values={formValues(decls, {})} onChange={() => undefined} />);
    expect(out).toContain('type="checkbox"');
    expect(out).toContain('More options');
    expect(out).toContain('type="number"');
    expect(out).toContain('min="1"');
    expect(out).toContain('easy (2)');
    expect(out).toContain('<textarea');
    expect(out).toContain('Separate them with commas');
    expect(out).toContain('cannot be changed here');
    expect(out.indexOf('L0')).toBeLessThan(out.indexOf('More options'));
    expect(out.indexOf('More options')).toBeLessThan(out.indexOf('L5'));
  });

  it('keeps Generate off with the reason until everyone is ready', () => {
    const out = html(<HostBox lobby={lobby([readySeat(1, 'a'), seat(2)])} act={act} />);
    expect(out).toMatch(/<button[^>]*disabled[^>]*>Generate/);
    expect(out).toContain('Seat 2 has no player yet.');
    expect(html(<HostBox lobby={lobby([readySeat(1, 'a')])} act={act} />)).not.toMatch(/<button[^>]*disabled[^>]*>Generate/);
  });

  it('lets the host lock and unlock the options', () => {
    expect(html(<HostBox lobby={lobby([readySeat(1, 'a')])} act={act} />)).toContain('>Lock options<');
    expect(html(<HostBox lobby={lobby([readySeat(1, 'a')], { options_locked: true })} act={act} />)).toContain('>Unlock options<');
  });

  it('asks a guest for a name before they claim, and an account for none', () => {
    const l = lobby([seat(1)], { you_host: false });
    expect(html(<SeatTable lobby={l} act={act} guest />)).toContain('Your name');
    expect(html(<SeatTable lobby={l} act={act} />)).not.toContain('Your name');
  });

  it('lets a holder edit nothing while locked, but the host can edit a held seat', () => {
    const mine = seat(1, { player: 'you', you: true, name: 'you', game: sk, game_name: 'Starfall Keep' });
    const locked = lobby([mine], { options_locked: true, you_host: false });
    expect(html(<SeatForm lobby={locked} seat={mine} games={[]} decls={[toggle]} act={act} />)).toMatch(/<fieldset[^>]*disabled/);
    const theirs = seat(2, { player: 'kes', name: 'kes', game: sk, game_name: 'Starfall Keep' });
    const hostView = lobby([mine, theirs], { options_locked: true });
    const out = html(<SeatForm lobby={hostView} seat={theirs} games={[]} decls={[toggle]} act={act} />);
    expect(out).not.toMatch(/<fieldset[^>]*disabled/);
    expect(out).not.toContain('>Ready<');
  });

  it('shows only the host the Generate box', () => {
    const l = lobby([readySeat(1, 'a')], { you_host: false, host: 'a' });
    expect(html(<LobbyView lobby={l} games={[]} act={act} />)).not.toContain('Generate');
    expect(html(<LobbyView lobby={{ ...l, you_host: true }} games={[]} act={act} />)).toContain('Generate');
  });

  it('after the start, waits for the room and then links to it', () => {
    const started = lobby([readySeat(1, 'a')], { state: 'started', world: 'w1' });
    const out = html(<LobbyView lobby={started} games={[]} act={act} />);
    expect(out).toContain('Making the room');
    expect(out).not.toContain('Claim');
    expect(out).not.toContain('Invite players');
    const room = { status: 'done' as const, room_key: 'k', address: 'h:1/k' };
    const host = html(<WorldState world="w1" room={room} host />);
    expect(host).toContain('href="/rooms/w1"');
    expect(host).toContain('h:1/k');
    // Another player sees where to connect, but not the host's room page (only its owner may read it).
    const player = html(<WorldState world="w1" room={room} host={false} />);
    expect(player).toContain('h:1/k');
    expect(player).not.toContain('href="/rooms/w1"');
    expect(html(<WorldState world="w1" room={{ status: 'failed', error: 'boom' }} host />)).toContain('boom');
  });
});
