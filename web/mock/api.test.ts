import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { CreateRoomRequest, Room, RoomSummary } from '../src/api/types';
import { handle } from './plugin';
import { DEMO_ADMIN_KEY, GENERATE_MS } from './store';
import { SEEDED_LOBBY, SEEDED_SECRET } from './lobbies';
import type { Lobby, SeatOptions } from '../src/api/lobby';

let server: Server;
let base = '';

beforeAll(async () => {
  server = createServer((req, res) => {
    handle(req, res).then((done) => {
      if (!done) res.writeHead(404).end();
    });
  });
  await new Promise<void>((ok) => server.listen(0, ok));
  base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});
afterAll(() => server.close());

const json = (method: string, path: string, body?: unknown, headers: Record<string, string> = {}) =>
  fetch(base + path, {
    method,
    headers: { 'Content-Type': 'application/json', ...headers },
    body: body === undefined ? undefined : JSON.stringify(body),
  });

describe('stub API', () => {
  it('lists the seeded rooms', async () => {
    const rooms = (await (await json('GET', '/api/rooms')).json()) as RoomSummary[];
    expect(rooms.map((r) => r.id)).toContain('friday-7k2q');
  });

  it('answers uploads with the same paths and records as the server', async () => {
    const put = (path: string, body: string) => fetch(`${base}${path}`, { method: 'PUT', body });
    const yaml = 'name: Alice\ngame: Starfall Keep\n---\nname: Bob\ngame:\n  Tidewater Farm: 1\n  Lantern Run: 2\n';
    const y = await put('/api/yamls?name=two%20players.yaml', yaml);
    expect(y.status).toBe(201);
    const rec = await y.json();
    expect(rec).toMatchObject({
      name: 'two players.yaml',
      players: [
        { name: 'Alice', game: 'Starfall Keep' },
        { name: 'Bob', game: 'Lantern Run, Tidewater Farm' },
      ],
    });
    expect(rec.id).toMatch(/^[0-9a-f]{64}$/);

    const w = await put('/api/apworlds?name=starfall_keep-1.2.0.apworld', 'zip bytes');
    expect(w.status).toBe(201);
    expect(await w.json()).toMatchObject({ module: 'starfall_keep', game: 'Starfall Keep', world_version: '1.2.0', bytes: 9 });

    expect((await put('/api/yamls?name=bad.yaml', 'game: X\n')).status).toBe(422);
    expect((await put('/api/yamls', 'name: A\ngame: B\n')).status).toBe(400);
  });

  it('refuses a room that is not ready and creates one that is', async () => {
    const req: CreateRoomRequest = {
      name: 'Test',
      apworlds: [],
      players: [{ id: 'p', fileName: 'a.yaml', name: 'Alice', game: 'Starfall Keep' }],
      rules: { hintCostPct: 10, releaseMode: 'goal', collectMode: 'goal', password: '', spoilerLog: true },
    };
    const refused = await json('POST', '/api/rooms', req);
    expect(refused.status).toBe(422);

    const ok = await json('POST', '/api/rooms', { ...req, players: [{ ...req.players[0], game: 'Archipela-Go' }] });
    expect(ok.status).toBe(201);
    const room = (await ok.json()) as Room;
    expect(room.slotList[0]).toMatchObject({ name: 'Alice', status: 'offline' });
    expect(room.adminKey).toBeTruthy();
  });

  it('needs the admin key for admin actions, and records them', async () => {
    const path = '/api/rooms/friday-7k2q/admin/items';
    expect((await json('POST', path, { to: 1, item: 'Moonlit Key' })).status).toBe(403);
    expect((await json('POST', path, { to: 1, item: 'Moonlit Key' }, { 'X-Admin-Key': DEMO_ADMIN_KEY })).status).toBe(200);
    const audit = await (await json('GET', '/api/rooms/friday-7k2q/admin/audit', undefined, { 'X-Admin-Key': DEMO_ADMIN_KEY })).json();
    expect(audit[0]).toMatchObject({ action: 'Sent item' });
  });

  it('hides the admin key from players', async () => {
    const room = (await (await json('GET', '/api/rooms/friday-7k2q')).json()) as Room;
    expect(room.adminKey).toBeUndefined();
  });

  it('answers unknown rooms and endpoints with 404', async () => {
    expect((await json('GET', '/api/rooms/nope')).status).toBe(404);
    expect((await json('GET', '/api/nothing')).status).toBe(404);
  });

  it('generates, waits in the lobby, starts, and frees its code on close', async () => {
    const req: CreateRoomRequest = {
      name: 'Lifecycle',
      apworlds: [],
      players: [{ id: 'p', fileName: null, name: 'Solo', game: 'Archipela-Go', defaults: true }],
      rules: { hintCostPct: 0, releaseMode: 'goal', collectMode: 'goal', password: '', spoilerLog: false },
    };
    const room = (await (await json('POST', '/api/rooms', req)).json()) as Room;
    expect(room.state).toBe('generating');
    expect(room.code).toMatch(/^[A-Z2-9]{6}$/);

    const found = await (await json('GET', `/api/codes/${room.code!.toLowerCase()}`)).json();
    expect(found).toEqual({ roomId: room.id });

    const key = { 'X-Admin-Key': room.adminKey! };
    const state = (s: string) => json('POST', `/api/rooms/${room.id}/admin/state`, { state: s }, key);
    expect((await state('running')).status).toBe(400); // not before generation ends

    await new Promise((ok) => setTimeout(ok, GENERATE_MS + 200));
    expect(((await (await json('GET', `/api/rooms/${room.id}`)).json()) as Room).state).toBe('lobby');
    expect((await state('running')).status).toBe(200);
    expect((await state('closed')).status).toBe(200);

    expect((await json('GET', `/api/codes/${room.code}`)).status).toBe(404);
    expect(((await (await json('GET', `/api/rooms/${room.id}`)).json()) as Room).code).toBeNull();
  }, 10_000);
});

describe('stub catalogue', () => {
  it('answers the catalogue routes like the server: make, page, post, withdraw', async () => {
    const made = await json('POST', '/api/games', { name: 'Lantern Run', description: 'Run.' });
    expect(made.status).toBe(201);
    expect((await made.json()).owner).toBe(true);
    expect((await json('POST', '/api/games', { name: 'lantern run' })).status).toBe(409);
    const posted = await json('POST', '/api/games/Lantern%20Run/versions', { version: '1.0', note: 'first', apworld: 'x' });
    expect(posted.status).toBe(201);
    expect((await posted.json()).versions[0].state).toBe('live');
    const out = await (await json('POST', '/api/games/Lantern%20Run/versions/1.0/withdraw')).json();
    expect(out.versions[0].state).toBe('withdrawn');
    expect((await json('POST', '/api/games/Starfall%20Keep/versions', { version: '9', apworld: 'x' })).status).toBe(403);
    expect((await json('GET', '/api/games/nothing')).status).toBe(404);
  });

  it('lists a page at a time by name ignoring case', async () => {
    const first = await (await json('GET', '/api/games?limit=1')).json();
    expect(first.items).toHaveLength(1);
    expect(first.next).toBe(first.items[0].name);
    const all = await (await json('GET', '/api/games')).json();
    expect(all.items.map((g: { name: string }) => g.name)).toContain('Starfall Keep');
  });
});

describe('stub lobbies', () => {
  const lobbyCall = async (method: string, path: string, body?: unknown, headers: Record<string, string> = { 'X-Invite-Secret': SEEDED_SECRET }) => {
    const res = await json(method, path, body, headers);
    return { status: res.status, body: await res.json() };
  };

  it('seeds a lobby you host with two other players and a free seat', async () => {
    const { status, body } = await lobbyCall('GET', `/api/lobbies/${SEEDED_LOBBY}`);
    expect(status).toBe(200);
    const l = body as Lobby;
    expect(l).toMatchObject({ key: SEEDED_LOBBY, rev: 1, host: 'you', you_host: true, state: 'open', world: null, options_locked: false, invite_secret: SEEDED_SECRET });
    expect(l.seats.map((s) => s.player)).toEqual(['kestrel', 'juniper', null]);
  });

  it('answers 404 for a missing or wrong invite secret and an unknown key', async () => {
    expect((await lobbyCall('GET', `/api/lobbies/${SEEDED_LOBBY}`, undefined, {})).status).toBe(404);
    expect((await lobbyCall('GET', `/api/lobbies/${SEEDED_LOBBY}`, undefined, { 'X-Invite-Secret': 'nope' })).status).toBe(404);
    expect((await lobbyCall('GET', '/api/lobbies/nope', undefined)).status).toBe(404);
  });

  it('runs a lobby from creation to a generated room', async () => {
    const made = await lobbyCall('POST', '/api/lobbies', { seats: [{ fixed: null }, { fixed: 'Tidewater Farm' }], rules: { games: ['Starfall Keep'] } }, {});
    expect(made.status).toBe(201);
    let l = made.body as Lobby;
    expect(l.key).toMatch(/^[a-z2-7]{10}$/);
    expect(l.invite_secret).toBeTruthy();
    expect(l.seats[1]).toMatchObject({ fixed: 'Tidewater Farm', game: { catalogue: 'Tidewater Farm', version: '0.1.0' } });
    const at = `/api/lobbies/${l.key}`;
    const h = { 'X-Invite-Secret': l.invite_secret! };
    const call = (method: string, path: string, body?: unknown) => lobbyCall(method, at + path, body, h);

    expect((await call('POST', '/generate')).status).toBe(409);
    expect((await call('GET', '/seats/1/options')).status).toBe(409);
    l = (await call('POST', '/seats/1/claim')).body;
    expect(l.seats[0]).toMatchObject({ player: 'you', you: true, name: 'you' });
    const claimedRev = l.rev;
    expect((await call('POST', '/seats/2/claim')).status).toBe(409);

    expect((await call('PUT', '/seats/1/game', { catalogue: 'Tidewater Farm' })).status).toBe(403);
    l = (await call('PUT', '/seats/1/game', { catalogue: 'Starfall Keep' })).body;
    expect(l.rev).toBeGreaterThan(claimedRev);
    expect(l.seats[0]).toMatchObject({ game: { catalogue: 'Starfall Keep', version: '1.2.0' }, game_name: 'Starfall Keep' });

    const opts = (await call('GET', '/seats/1/options')).body as SeatOptions;
    expect(new Set(opts.options.map((o) => o.kind))).toEqual(
      new Set(['toggle', 'choice', 'text_choice', 'range', 'named_range', 'set', 'list', 'dict', 'text', 'other']),
    );
    expect((await call('PUT', '/seats/1/options', { name: 'Kes', options: { star_count: 99 } })).status).toBe(400);
    expect((await call('PUT', '/seats/1/options', { name: 'Kes', options: { nope: 1 } })).status).toBe(400);
    l = (await call('PUT', '/seats/1/options', { name: 'Kes', options: { goal: 'both', death_link: false } })).body;
    expect(l.seats[0]).toMatchObject({ name: 'Kes', options: { goal: 'both' } });

    l = (await call('POST', '/seats/1/ready')).body;
    expect(l.seats[0].ready).toBe(true);
    expect((await call('PUT', '/seats/1/options', { name: 'Kes', options: {} })).status).toBe(409);
    expect(((await call('POST', '/lock')).body as Lobby).options_locked).toBe(true);
    l = (await call('POST', '/unlock')).body;
    expect(l).toMatchObject({ options_locked: false });
    expect(l.seats[0].ready).toBe(false);
    l = (await call('POST', '/seats/1/leave')).body;
    expect(l.seats[0]).toMatchObject({ player: null, game: null, options: {} });
  });

  it('lets a guest claim with a name and get a guest key, and locks options', async () => {
    const h = { 'X-Invite-Secret': SEEDED_SECRET };
    const at = `/api/lobbies/${SEEDED_LOBBY}`;
    const noName = await lobbyCall('POST', `${at}/seats/3/claim`, {}, { ...h, 'X-Guest-Key': 'unknown' });
    expect(noName.status).toBe(400);
    const claimed = await lobbyCall('POST', `${at}/seats/3/claim`, { name: 'Wren' }, { ...h, 'X-Guest-Key': 'unknown' });
    const l = claimed.body as Lobby;
    expect(l.guest_key).toBeTruthy();
    expect(l.seats[2]).toMatchObject({ player: 'Wren', you: true, name: 'Wren' });
    expect(l.invite_secret).toBeUndefined();
    const guest = { ...h, 'X-Guest-Key': l.guest_key! };
    await lobbyCall('PUT', `${at}/seats/3/game`, { catalogue: 'Tidewater Farm' }, guest);
    expect((await lobbyCall('POST', `${at}/lock`, undefined, guest)).status).toBe(403);
    const locked = (await lobbyCall('POST', `${at}/lock`)).body as Lobby;
    expect(locked.options_locked).toBe(true);
    expect((await lobbyCall('PUT', `${at}/seats/3/options`, { name: 'Wren', options: {} }, guest)).status).toBe(409);
    expect((await lobbyCall('PUT', `${at}/seats/3/options`, { name: 'Wren', options: { goal: 'both' } })).status).toBe(200);
    await lobbyCall('POST', `${at}/seats/3/ready`, undefined, guest);
    expect((await lobbyCall('POST', `${at}/seats/3/unready`, undefined, guest)).status).toBe(409);
    await lobbyCall('POST', `${at}/seats/3/leave`, undefined, guest);
    await lobbyCall('POST', `${at}/unlock`);
  });

  it('generates a room the world route reports on', async () => {
    const made = (await lobbyCall('POST', '/api/lobbies', { seats: [{ fixed: 'Tidewater Farm' }], rules: { games: null } }, {})).body as Lobby;
    const at = `/api/lobbies/${made.key}`;
    const h = { 'X-Invite-Secret': made.invite_secret! };
    await lobbyCall('POST', `${at}/seats/1/claim`, undefined, h);
    await lobbyCall('POST', `${at}/seats/1/ready`, undefined, h);
    const g = await lobbyCall('POST', `${at}/generate`, undefined, h);
    expect(g.status).toBe(200);
    const l = g.body as Lobby;
    expect(l.state).toBe('started');
    const w = await lobbyCall('GET', `/api/worlds/${l.world}`);
    expect(w.body).toMatchObject({ id: l.world, status: 'running' });
    expect((await lobbyCall('GET', `/api/rooms/${l.world}`)).body.slotList.map((x: { name: string }) => x.name)).toEqual(['you']);
    expect((await lobbyCall('POST', `${at}/seats/1/unready`, undefined, h)).status).toBe(409);
  });
});
