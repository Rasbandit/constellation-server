import type { Game, GamePage, GameVersion } from '../src/api/catalogue';
import { NotFound } from './store';

// Stub of the game catalogue (`/api/games`, crates/server/src/catalogue.rs). Same paths and
// shapes; it takes the happy path: everyone is the stub user `you`, and a new version goes live
// at once (the server checks it first, which can take minutes), and `you` is also an admin, so
// the review controls show. One seeded game shows every state a version can be in; another
// waits for review with a look-alike name. A new game waits for review too.

/** The stub's signed-in account. */
export const STUB_USER = 'you';

class Conflict extends Error {
  status = 409;
}
class Forbidden extends Error {
  status = 403;
}
class Bad extends Error {
  status = 400;
}

interface Stored {
  game: Game;
  owners: string[];
  versions: GameVersion[];
}

const games = new Map<string, Stored>();
const key = (name: string) => name.toLowerCase();

const v = (version: string, state: GameVersion['state'], extra: Partial<GameVersion> = {}): GameVersion => ({
  version,
  note: '',
  apworld: `stub-${version}`,
  generator: '0.6.8',
  state,
  error: null,
  scan: [],
  ...extra,
});

function seed() {
  games.set(key('Starfall Keep'), {
    game: { name: 'Starfall Keep', description: 'A tower climb with a shuffled keyring.', created_by: 'kestrel', approved: true, review_flags: [] },
    owners: ['kestrel'],
    versions: [
      v('1.3.0', 'checking', { note: 'New floor.' }),
      v('1.2.1', 'failed', {
        note: 'Faster climb.',
        error: 'check 3 (test seed 4 of 20, seed 815526): KeyError: Silver Key',
        scan: [{ file: 'starfall/client.py', line: 12, reason: 'connects to the network', blocks: false }],
      }),
      v('1.2.0', 'live', { note: 'Two new bosses.' }),
      v('1.1.0', 'withdrawn', { note: 'Broke the second floor.' }),
      v('1.0.0', 'needs_update', { note: 'First release.' }),
    ],
  });
  games.set(key('Tidewater Farm'), {
    game: { name: 'Tidewater Farm', description: 'Crops, tides and a lighthouse.', created_by: STUB_USER, approved: true, review_flags: [] },
    owners: [STUB_USER],
    versions: [
      v('0.2.0', 'failed', {
        error: 'check 4 (code scan): 1 serious, tidewater/__init__.py:3 runs other programs',
        scan: [
          { file: 'tidewater/__init__.py', line: 3, reason: 'runs other programs', blocks: true },
          { file: 'tidewater/data.py', line: 40, reason: 'holds a long encoded text', blocks: false },
        ],
      }),
      v('0.1.0', 'live', { note: 'First release.' }),
    ],
  });
  games.set(key('Starfal Keep'), {
    game: { name: 'Starfal Keep', description: 'The real tower climb, honest.', created_by: 'magpie', approved: false, review_flags: [{ kind: 'similar_name', game: 'Starfall Keep' }] },
    owners: ['magpie'],
    versions: [v('1.0.0', 'live', { scan: [{ file: 'starfal/client.py', line: 8, reason: 'connects to the network', blocks: false }] })],
  });
}
seed();

function get(name: string): Stored {
  const g = games.get(key(name));
  if (!g) throw new NotFound('no such game');
  return g;
}

function page(s: Stored): GamePage {
  return { ...s.game, owner: s.owners.includes(STUB_USER), you_review: true, owners: [...s.owners].sort(), versions: s.versions };
}

function owned(name: string): Stored {
  const s = get(name);
  if (!s.owners.includes(STUB_USER)) throw new Forbidden('only an owner of the game may do that');
  return s;
}

export const catalogue = {
  list(after: string | null, limit: number) {
    const all = [...games.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
    const from = after === null ? all : all.filter(([k]) => k > key(after));
    const items = from.slice(0, limit).map(([, s]) => s.game);
    return { items, next: from.length > limit ? items[items.length - 1].name : null };
  },
  page: (name: string) => page(get(name)),
  create(name: string, description: string): GamePage {
    const n = name.trim();
    if (n === '' || n.includes('/')) throw new Bad('name must be 1 to 100 bytes, without /');
    if (games.has(key(n))) throw new Conflict('a game of that name exists');
    const s: Stored = { game: { name: n, description: description.trim(), created_by: STUB_USER, approved: false, review_flags: [] }, owners: [STUB_USER], versions: [] };
    games.set(key(n), s);
    return page(s);
  },
  addVersion(name: string, body: { version?: string; note?: string; apworld?: string }): GamePage {
    const s = owned(name);
    const version = (body.version ?? '').trim();
    if (version === '' || !body.apworld) throw new Bad('expected {"version": text, "note": text, "apworld": id}');
    if (s.versions.some((x) => x.version === version)) throw new Conflict('the game has that version');
    s.versions.unshift(v(version, 'live', { note: (body.note ?? '').trim(), apworld: body.apworld }));
    return page(s);
  },
  withdraw(name: string, version: string): GamePage {
    const s = owned(name);
    const found = s.versions.find((x) => x.version === version);
    if (!found) throw new NotFound('no such version');
    found.state = 'withdrawn';
    return page(s);
  },
  /** The stub user is an admin, so it may approve any game's live version. */
  approve(name: string, version: string): GamePage {
    const s = get(name);
    const found = s.versions.find((x) => x.version === version);
    if (!found) throw new NotFound('no such version');
    if (found.state !== 'live') throw new Conflict(`version ${version} is ${found.state}; only a live one is approved`);
    s.game.approved = true;
    return page(s);
  },
  addOwner(name: string, who: string): GamePage {
    const s = owned(name);
    if (!s.owners.includes(who)) s.owners.push(who);
    return page(s);
  },
  removeOwner(name: string, who: string): GamePage {
    const s = owned(name);
    if (!s.owners.includes(who)) throw new NotFound('that account is not an owner');
    if (s.owners.length === 1) throw new Conflict('a game keeps at least one owner');
    s.owners = s.owners.filter((o) => o !== who);
    return page(s);
  },
};
