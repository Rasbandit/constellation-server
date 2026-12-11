import { renderToString } from 'react-dom/server';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { GameRows } from '../pages/Games';
import { GameView, VersionHistory, versionStateLabel } from '../pages/GamePage';
import { allGames, api, legacyBody } from './client';
import { catalogueWorld, liveVersion, searchGames, splitFlags, type GamePage, type GameVersion, type VersionState } from './catalogue';
import type { ApWorld } from './types';

afterEach(() => vi.unstubAllGlobals());

/** A fake server: answers each call with the next reply and records the paths asked. */
function server(...replies: unknown[]) {
  const calls: { method: string; path: string; body?: unknown }[] = [];
  vi.stubGlobal('fetch', async (path: string, init: RequestInit = {}) => {
    calls.push({ method: init.method ?? 'GET', path, body: init.body ? JSON.parse(String(init.body)) : undefined });
    return new Response(JSON.stringify(replies.shift() ?? {}), { status: 200 });
  });
  return calls;
}

const version = (v: string, state: VersionState, extra: Partial<GameVersion> = {}): GameVersion => ({
  version: v,
  note: '',
  apworld: `id-${v}`,
  generator: '0.6.8',
  state,
  error: null,
  scan: [],
  ...extra,
});

const page = (versions: GameVersion[], owner = false, extra: Partial<GamePage> = {}): GamePage => ({
  name: 'Wind Waker',
  description: 'Sail.',
  created_by: 'ann',
  approved: true,
  review_flags: [],
  you_review: false,
  owner,
  owners: ['ann'],
  versions,
  ...extra,
});

const html = (node: JSX.Element) => renderToString(<MemoryRouter>{node}</MemoryRouter>);

describe('catalogue data', () => {
  it('finds the newest live version, newest upload first', () => {
    const p = page([version('3', 'checking'), version('2', 'live'), version('1', 'live')]);
    expect(liveVersion(p)?.version).toBe('2');
    expect(liveVersion(page([version('1', 'failed'), version('0', 'withdrawn')]))).toBeUndefined();
  });

  it('splits the scan into what blocked a version and the warnings', () => {
    const scan = [
      { file: 'a.py', line: 1, reason: 'runs other programs', blocks: true },
      { file: 'b.py', line: 2, reason: 'connects to the network', blocks: false },
      { file: 'c.py', line: 3, reason: 'from before blocks existed' },
    ];
    const { blocking, warnings } = splitFlags(scan);
    expect(blocking.map((f) => f.file)).toEqual(['a.py']);
    expect(warnings.map((f) => f.file)).toEqual(['b.py', 'c.py']);
    expect(splitFlags(null)).toEqual({ blocking: [], warnings: [] });
  });

  it('searches by name ignoring case', () => {
    const games = ['Wind Waker', 'Ocarina', 'Windfall'].map((name) => ({ name, description: '', created_by: 'x', approved: true, review_flags: [] }));
    expect(searchGames(games, ' wind ').map((g) => g.name)).toEqual(['Wind Waker', 'Windfall']);
    expect(searchGames(games, '')).toHaveLength(3);
  });

  it('turns a catalogue game into the room world file, named by its upload when the server lists it', () => {
    const rec: ApWorld = { id: 'id-2', fileName: 'ww.apworld', game: 'The Wind Waker', version: '2', sizeBytes: 9, module: 'tww' };
    const w = catalogueWorld(page([version('2', 'live')]), [rec]);
    expect(w).toMatchObject({ id: 'id-2', game: 'The Wind Waker', module: 'tww', version: '2', catalogue: 'Wind Waker' });
    expect(catalogueWorld(page([version('2', 'live')]), [])?.game).toBe('Wind Waker');
    expect(catalogueWorld(page([version('1', 'failed')]), [rec])).toBeUndefined();
  });

  it('asks the server for catalogue games by name and uploads by id', () => {
    const files: ApWorld[] = [
      { id: 'up', fileName: 'x.apworld', game: 'X', version: '1', sizeBytes: 1 },
      { id: 'id-2', fileName: 'Wind Waker 2', game: 'TWW', version: '2', sizeBytes: 0, catalogue: 'Wind Waker' },
    ];
    expect(legacyBody(files, ['y'])).toEqual({ apworlds: ['up'], games: ['Wind Waker'], yamls: ['y'] });
    expect(legacyBody(files.slice(0, 1), ['y'])).toEqual({ apworlds: ['up'], yamls: ['y'] });
  });

  it('follows the list pages until the last', async () => {
    const calls = server(
      { items: [{ name: 'A', description: '', created_by: 'x' }], next: 'A' },
      { items: [{ name: 'B', description: '', created_by: 'x' }], next: null },
    );
    expect((await allGames()).map((g) => g.name)).toEqual(['A', 'B']);
    expect(calls.map((c) => c.path)).toEqual(['/api/games', '/api/games?after=A']);
  });

  it('calls the catalogue routes the server has', async () => {
    const calls = server({}, {}, {}, {});
    await api.catalogue.create('Wind Waker', 'Sail.');
    await api.catalogue.addVersion('Wind Waker', { version: '1.0', note: 'first', apworld: 'abc' });
    await api.catalogue.withdraw('Wind Waker', '1.0');
    await api.catalogue.addOwner('Wind Waker', 'bob');
    expect(calls).toEqual([
      { method: 'POST', path: '/api/games', body: { name: 'Wind Waker', description: 'Sail.' } },
      { method: 'POST', path: '/api/games/Wind%20Waker/versions', body: { version: '1.0', note: 'first', apworld: 'abc' } },
      { method: 'POST', path: '/api/games/Wind%20Waker/versions/1.0/withdraw', body: undefined },
      { method: 'PUT', path: '/api/games/Wind%20Waker/owners/bob', body: undefined },
    ]);
  });

  it('keeps the stub demo lists off the catalogue paths', async () => {
    const calls = server({ builtin: [], known: [] });
    await api.games();
    expect(calls[0].path).toBe('/api/stub/games');
  });
});

describe('the game pages', () => {
  it('shows every version state by name', () => {
    const states: VersionState[] = ['checking', 'live', 'failed', 'withdrawn', 'needs_update'];
    const out = html(<VersionHistory versions={states.map((s, i) => version(`${i}`, s))} owner={false} game="g" />);
    for (const s of states) expect(out).toContain(versionStateLabel[s]);
  });

  it('shows an owner why a version failed and what the scan found; others see only the state', () => {
    const failed = version('2', 'failed', {
      error: 'check 4 (code scan): 1 serious, a.py:3 runs other programs',
      scan: [
        { file: 'a.py', line: 3, reason: 'runs other programs', blocks: true },
        { file: 'b.py', line: 7, reason: 'connects to the network', blocks: false },
      ],
    });
    const owner = html(<VersionHistory versions={[failed]} owner game="g" />);
    expect(owner).toContain('check 4 (code scan)');
    expect(owner).toContain('Blocked by the code scan');
    expect(owner).toContain('Code scan warnings');
    expect(owner).toContain('b.py:7');
    const other = html(<VersionHistory versions={[failed]} owner={false} game="g" />);
    expect(other).toContain(versionStateLabel.failed);
    expect(other).not.toContain('check 4');
    expect(other).not.toContain('a.py');
  });

  it('offers an owner to withdraw any version not withdrawn yet', () => {
    const out = html(<VersionHistory versions={[version('2', 'live'), version('1', 'withdrawn')]} owner game="g" />);
    expect(out.match(/>Withdraw</g)).toHaveLength(1);
    expect(html(<VersionHistory versions={[version('2', 'live')]} owner={false} game="g" />)).not.toContain('Withdraw');
    expect(html(<VersionHistory versions={[]} owner game="g" />)).toContain('No versions yet');
  });

  it('makes a room only of a game with a live version, and says players bring their own copy', () => {
    const live = html(<GameView page={page([version('2', 'live', { note: 'New boat.' })])} onChange={() => undefined} />);
    expect(live).toContain('href="/create?game=Wind%20Waker"');
    expect(live).toContain('New boat.');
    expect(live).toContain('brings their own copy');
    const none = html(<GameView page={page([version('1', 'checking')])} onChange={() => undefined} />);
    expect(none).not.toContain('Make a room');
    expect(none).toContain('No version is live yet');
  });

  it('gives owners the upload and owner tools, and nobody else', () => {
    expect(html(<GameView page={page([], true)} onChange={() => undefined} />)).toContain('Upload a new version');
    expect(html(<GameView page={page([], false)} onChange={() => undefined} />)).not.toContain('Upload a new version');
  });

  it('tells owners an unapproved game waits for an admin, and gives admins the approve button', () => {
    const versions = [version('2', 'live'), version('1', 'failed')];
    const waiting = page(versions, true, { approved: false });
    const owner = html(<GameView page={waiting} onChange={() => undefined} />);
    expect(owner).toContain('Waiting for an admin to approve it');
    expect(owner).not.toContain('Approve and list');
    const versionsScanned = [version('2', 'live', { scan: [{ file: 'net.py', line: 4, reason: 'connects to the network', blocks: false }] })];
    const flags = [{ kind: 'similar_name', game: 'Wind Wakr' }, { kind: 'new_account' }];
    const admin = html(
      <GameView page={page(versionsScanned, false, { approved: false, you_review: true, review_flags: flags })} onChange={() => undefined} />,
    );
    expect(admin.match(/>Approve and list</g)).toHaveLength(1);
    expect(admin).toContain('looks like');
    expect(admin).toContain('href="/games/Wind%20Wakr"');
    expect(admin).toContain('Flagged for review: new_account');
    expect(admin).toContain('net.py:4');
    expect(admin).not.toContain('>Withdraw<');
    const approved = html(<GameView page={page(versions, false, { you_review: true })} onChange={() => undefined} />);
    expect(approved).not.toContain('Waiting for an admin');
    expect(approved).not.toContain('Approve and list');
  });

  it('asks the server to approve a version', async () => {
    const calls = server({});
    await api.catalogue.approve('Wind Waker', '1.0');
    expect(calls).toEqual([{ method: 'POST', path: '/api/games/Wind%20Waker/versions/1.0/approve', body: undefined }]);
  });

  it('lists games with links, and says when a search finds none', () => {
    const games = [{ name: 'Wind Waker', description: 'Sail.', created_by: 'ann', approved: true, review_flags: [] }];
    const listed = html(<GameRows games={games} loading={false} query="" />);
    expect(listed).toContain('href="/games/Wind%20Waker"');
    expect(listed).not.toContain('Waiting for approval');
    expect(html(<GameRows games={[{ ...games[0], approved: false }]} loading={false} query="" />)).toContain('Waiting for approval');
    expect(html(<GameRows games={[]} loading={false} query="zelda" />)).toContain('No game matches');
    expect(html(<GameRows games={[]} loading={false} query="" />)).toContain('No games yet');
  });
});
