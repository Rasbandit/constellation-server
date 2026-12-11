import type { ApWorld } from './types';

// The game catalogue (`/api/games`, crates/server/src/catalogue.rs): games, their owners and
// their versions. A version is checked by the server before it is `live` (crates/server/src/
// checks.rs); new rooms use a game's newest live version.

/** Where a version is. */
export type VersionState = 'checking' | 'live' | 'failed' | 'withdrawn' | 'needs_update';

/** One thing the code scan flagged. `blocks`: it failed the version; otherwise a warning. */
export interface ScanFlag {
  file: string;
  line: number;
  reason: string;
  blocks?: boolean;
}

export interface GameVersion {
  version: string;
  note: string;
  /** The `.apworld` upload's id. */
  apworld: string;
  /** The generator version it was checked with. */
  generator: string;
  state: VersionState;
  /** Why its check failed, when it did: which check and the error. */
  error: string | null;
  /** The code scan's flags; null until the scan has run. */
  scan: ScanFlag[] | null;
}

/** A row of `GET /api/games`. */
export interface Game {
  name: string;
  description: string;
  created_by: string;
  /**
   * Whether an admin has approved it (#192). Until then only its owners and the admins see it,
   * and only they can make a room of it.
   */
  approved: boolean;
  /** What an admin reviewing it should look at; sent to admins only, else empty. */
  review_flags: ReviewFlag[];
}

/**
 * One thing a reviewing admin should look at. `similar_name`: its name looks like `game`'s.
 * The server may add kinds; one the web app does not know is shown by its `kind`.
 */
export type ReviewFlag = { kind: 'similar_name'; game: string } | { kind: string; [field: string]: unknown };

/** `GET /api/games/:game`: the game, its owners and versions (newest upload first). */
export interface GamePage extends Game {
  /** Whether the caller owns it. */
  owner: boolean;
  /** Whether the caller is an admin, who may approve it. */
  you_review: boolean;
  owners: string[];
  versions: GameVersion[];
}

export interface GameList {
  items: Game[];
  /** The `after` of the next page; null on the last. */
  next: string | null;
}

/** The version a new room of this game uses: its newest live one (versions come newest first). */
export function liveVersion(page: Pick<GamePage, 'versions'>): GameVersion | undefined {
  return page.versions.find((v) => v.state === 'live');
}

/** The flags that failed a version, and the warnings. */
export function splitFlags(scan: ScanFlag[] | null): { blocking: ScanFlag[]; warnings: ScanFlag[] } {
  const all = scan ?? [];
  return { blocking: all.filter((f) => f.blocks === true), warnings: all.filter((f) => f.blocks !== true) };
}

/** Games whose name holds `query`, ignoring case and spaces at either end. */
export function searchGames(games: Game[], query: string): Game[] {
  const q = query.trim().toLowerCase();
  return q === '' ? games : games.filter((g) => g.name.toLowerCase().includes(q));
}

/**
 * A catalogue game as a room's world file: its newest live version, with the game and module
 * its upload record names (`records`, when the server lists it), else the catalogue's name.
 */
export function catalogueWorld(page: GamePage, records: ApWorld[]): ApWorld | undefined {
  const live = liveVersion(page);
  if (!live) return undefined;
  const rec = records.find((r) => r.id === live.apworld);
  return {
    id: live.apworld,
    fileName: `${page.name} ${live.version}`,
    game: rec?.game ?? page.name,
    version: live.version,
    sizeBytes: rec?.sizeBytes ?? 0,
    module: rec?.module,
    catalogue: page.name,
  };
}
