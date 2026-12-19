# Web UI (React prototype)

A React + Vite front end for creating, playing and hosting rooms. On its own it runs on a stub: `mock/` answers every `/api/*` endpoint inside the Vite dev server with seeded, in-memory demo data and always takes the happy path. Pointed at a real server (see "Uploads through the server"), it creates and shows real rooms instead.

This is the web UI that ships: the server binary serves its build on the room port (`docs/ROADMAP.md`, Tech choices; `docs/container.md`, Web UI).

## Run

```sh
cd web
bun install          # or npm install
bun --bun run dev    # or npm run dev; http://localhost:5173
bun --bun run test   # vitest: readiness rules and the stub API
bun --bun run build  # type-check and bundle
```

The seeded rooms use the admin key `demo-admin`. The stub hands every room's admin key to the home page so you can open each admin view. The seeded lobby is `/j/seedlobby2#seeded-invite-secret`: you host it, two demo players sit in it and seat 3 is free. The stub caller is the account `you`; a request with an `X-Guest-Key` header the stub did not issue acts as a new guest (the claim needs a name and answers with `guest_key`).

## Pages

| Route | For | What it does |
|---|---|---|
| `/` | everyone | Create or join a room; active and closed rooms with who is online and who is done |
| `/create` | host | Room name and rules, player YAMLs (or a player with game defaults), APWorlds. A checklist shows what blocks generation: missing APWorlds per game, duplicate world versions, unreadable YAMLs, empty, padded, overlong or duplicate connection names. Connection names are editable inline. |
| `/lobby/new` | host (signed in) | Start a lobby: how many seats, each one the player's choice or fixed to a catalogue game, and what player's-choice seats may pick (any catalogue game or a list). You land on the join link. |
| `/j/:key#secret` | anyone with the link | The join link; the invite secret is in the URL fragment and goes in `X-Invite-Secret`. Accounts and guests (who give a display name; the server's `guest_key` is kept in localStorage and sent as `X-Guest-Key`) claim a seat, pick a game from the catalogue, set the connection name and the game's options (simple ones first, the rest under "More options"), and say they are ready. The host can lock and unlock options, edit a held seat's options and generate once every seat is held, has a game and is ready. Read again every 3 s while open; an answer with a lower `rev` than the one shown is ignored. |
| `/rooms/:id` | players | Connect details (server, player name, password) with copy buttons; "I am" picks your player (kept in this browser) and personalises the page: your progress, items sent to you highlighted, hints split into "you are looking for" and "in your world for others", and hint status you can set. Live feed with filters; chat. |
| `/rooms/:id/admin` | host | Room stats, pause, resume, close (with confirmation). Per player: send item (autocomplete from the game's item list), give a free hint, rename, set player password, release, collect, disconnect (each destructive action asks twice). Editable rules with a save bar, broadcast, and a log of every host action. |

The admin link carries `?key=`; the page stores the key in this browser and removes it from the address bar.

## API contract

Types are in `src/api/types.ts`. Names follow CWP v1 (`crates/proto/schema/cwp-v1.json`) where they overlap.

| Method | Path | Body | Returns |
|---|---|---|---|
| GET | `/api/stub/games` | | stub only: `{ builtin, known }` demo game names |
| GET | `/api/stub/games/:game` | | stub only: `GameCatalog` (items with flags, and `locations`, the check names) |
| GET | `/api/games?after=&limit=` | | catalogue page `{ items, next }` |
| POST | `/api/games` | `{ name, description }` | 201, the game page |
| GET | `/api/games/:game` | | game page: owners, versions with state, error and scan |
| POST | `/api/games/:game/versions` | `{ version, note, apworld }` | 201, the game page (stub: live at once) |
| POST | `/api/games/:game/versions/:version/withdraw` | | the game page |
| POST | `/api/games/:game/versions/:version/approve` | | the game page; server admins only, a live version (stub: `you` is an admin) |
| PUT / DELETE | `/api/games/:game/owners/:name` | | the game page |
| GET | `/api/admins` | | `{ admins: [{ name, server }] }`; admins only (403) |
| PUT / DELETE | `/api/admins/:name` | | the admins list; 404 no such account, 409 a server-set or the last admin |
| GET | `/api/apworlds` | | stored `.apworld` records |
| PUT | `/api/apworlds?name=<file>` | raw `.apworld` | 201 (200 if already stored) `{id, name, bytes, module, game, world_version, ...}` |
| PUT | `/api/yamls?name=<file>` | raw `.yaml` | 201 (200 if already stored) `{id, name, bytes, players: [{name, game}]}` |
| PUT | `/api/manifests?name=<file>` | raw `.json` manifest | 201 (200 if already stored) `{id, name, bytes, game, version, items, locations}` |
| POST | `/api/lobbies` | `{ seats: [{ fixed }], rules: { games } }` (signed in) | 201, the lobby view (`src/api/lobby.ts`) with `invite_secret` |
| GET | `/api/lobbies/:key` | header `X-Invite-Secret` (every route below too; missing or wrong is 404) | the lobby view |
| POST | `/api/lobbies/:key/seats/:n/claim` | `{ name }` (required for guests) | the lobby view, plus `guest_key` for a new guest |
| POST | `/api/lobbies/:key/seats/:n/leave`, `/ready`, `/unready`, `/api/lobbies/:key/lock`, `/unlock` | | the lobby view |
| PUT | `/api/lobbies/:key/seats/:n/game` | `{ catalogue }` | the lobby view |
| GET | `/api/lobbies/:key/seats/:n/options` | | `{ game, options: [declaration] }` |
| PUT | `/api/lobbies/:key/seats/:n/options` | `{ name, options }` | the lobby view |
| POST | `/api/lobbies/:key/generate` | | the lobby view, `state: "started"` and `world` set |
| GET | `/api/worlds/:id` | | the world job's status (stub: only for rooms a lobby made) |
| GET | `/api/rooms` | | `RoomSummary[]` |
| POST | `/api/rooms/check` | `CreateRoomRequest` | readiness checks |
| POST | `/api/rooms` | `CreateRoomRequest` | 201 `Room` with `adminKey`, or 422 with the failing checks |
| GET | `/api/rooms/:id` | | `Room` (`adminKey` only with a matching `X-Admin-Key`) |
| GET | `/api/rooms/:id/feed?after=seq` | | `FeedItem[]` after that `seq` |
| GET | `/api/rooms/:id/stream` | | server-sent events, `event: feed`, `id:` = `seq` |
| GET | `/api/rooms/:id/hints` | | `Hint[]` |
| POST | `/api/rooms/:id/hints/:hint` | `{ status }` | `Hint` |
| POST | `/api/rooms/:id/chat` | `{ slot, text }` | `FeedItem` |

Admin endpoints need `X-Admin-Key` (403 without it), under `/api/rooms/:id/admin`:

| Method | Path | Body |
|---|---|---|
| GET | `/audit` | |
| POST | `/items` | `{ to, item, count }` |
| POST | `/hints` | `{ slot, item }` |
| POST | `/slots/:slot/release`, `/collect`, `/kick` | |
| PATCH | `/slots/:slot` | `{ name?, password? }` |
| POST | `/broadcast` | `{ text }` |
| PATCH | `/rules` | partial `RoomRules` |
| POST | `/state` | `{ state: "running" \| "paused" \| "closed" }` |

The feed is resumable: entries carry the room log `seq`, and after a reconnect the page asks for `feed?after=<last seq>` before relying on the stream again.

The two upload routes are the server's own (`crates/server/src/worlds/`): same paths, raw bodies, records and status codes, with errors as plain text. `src/api/uploads.ts` turns the records into what the pages use: one player per YAML document, and a weighted `game` ("A, B") needs an APWorld for each game it can roll.

## Uploads through the server

Point the dev server at the server's world API and `/api` (sign-up, login, uploads, generation, rooms) goes there, cookies included:

```sh
CONSTELLATION_ADMIN_URL=http://127.0.0.1:<server port> bun --bun run dev
```

The API is on the server's one port (the `listening addr=` log line; use an SSH tunnel for a remote one). Sign up on the `/signup` page; the session cookie is the only credential. The server inspects uploads in a bubblewrap sandbox, so it needs Linux.

With the server configured, the pages show the real server and nothing from the stub:

- **Create room** posts the uploaded ids to `POST /api/worlds` and polls `GET /api/worlds/:id` until the server hosts the world as a room (the server needs `--rooms` as well as `--data-dir`). The room is the world: its page is `/rooms/<world id>`, named by its room key. Every player must come from an uploaded YAML. The page asks for no room name, password or rules, because the server cannot take them from it yet (the password is the server's `CONSTELLATION_ROOM_PASSWORD`); a second world with a seed name the server already hosts fails instead of sharing that room.
- **The room pages** read `GET /api/worlds/:id/room` (seed, key, join address `{host}:{port}/{room_key}` from the server's `--public-host`, or `{url}/{room_key}` when that is a `ws://` or `wss://` URL, and per player: connected from live connections, checks done of total checks, items received, goal; and every hint once, with its finder, receiver, item, check, status and whether it is found) and the event stream `GET /api/worlds/:id/room/events` (server-sent events: items, checks, goals, hints and hint status changes, joins, leaves, chat). Hints show on both pages, read-only: a player marks a hint from their client. The stream resumes by itself; after a server restart it sends a reset and the page starts its feed over. A new stream replays at most the newest `view_history_events` (400) events, and at most `view_streams` (64) are open at once (`crates/config`).
- **Not available yet**, so hidden: send item, free hints, rename, player passwords, release, collect, disconnect, pause, start, close, broadcast, rules, the host action log, chat from the page, setting a hint's status from the page, the room list and room codes. The admin page says so. A renamed player still connects with the name in their YAML.

Only the dev server's own pages can use the proxy: a request for a proxied path whose `Host` is not a loopback name, or whose `Origin` or `Sec-Fetch-Site` says it comes from another page, gets 403 before the token is added (`mock/proxy.ts`, `adminGuard`). Without the proxy, every page carries a "Demo data" banner: rooms, players, checks and activity are made up by the stub, and the shared demo admin key stands in for host sign-in.
