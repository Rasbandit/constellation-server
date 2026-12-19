import type { IncomingMessage, ServerResponse } from 'node:http';
import type { Plugin } from 'vite';
import type { CreateRoomRequest, HintStatus, RoomState } from '../src/api/types';
import { checkReadiness } from '../src/lib/readiness';
import { catalogFor, knownGames } from './catalog';
import { siteAdmins } from './admins';
import { catalogue } from './games';
import { lobbyStub, type Caller } from './lobbies';
import { NotFound, Refused, store, subscribe, Unprocessable } from './store';

// Stub of the web API. Every handler takes the happy path over seeded data in `store.ts`.
// The routes and shapes are the contract the real server implements (see README.md).

type Params = Record<string, string>;
interface Ctx {
  req: IncomingMessage;
  res: ServerResponse;
  params: Params;
  query: URLSearchParams;
  body: () => Promise<Uint8Array>;
  json: <T>() => Promise<T>;
}
type Handler = (ctx: Ctx) => unknown | Promise<unknown>;

const routes: { method: string; pattern: RegExp; keys: string[]; handler: Handler }[] = [];
function route(method: string, path: string, handler: Handler) {
  const keys: string[] = [];
  const pattern = new RegExp(
    `^${path.replace(/:(\w+)/g, (_, k: string) => {
      keys.push(k);
      return '([^/]+)';
    })}$`,
  );
  routes.push({ method, pattern, keys, handler });
}

function requireAdmin(ctx: Ctx) {
  const key = ctx.req.headers['x-admin-key'];
  if (!store.adminKeyOk(ctx.params.id, typeof key === 'string' ? key : undefined)) {
    throw Object.assign(new Error('Admin key missing or wrong'), { status: 403 });
  }
}
const slotParam = (ctx: Ctx) => Number(ctx.params.slot);

// ---- Games and files -----------------------------------------------------------------------

// The stub's own demo lists (a real server has none): /api/games is the catalogue there.
route('GET', '/api/stub/games', () => ({ builtin: store.builtinGames(), known: knownGames() }));
route('GET', '/api/stub/games/:game', (ctx) => catalogFor(decodeURIComponent(ctx.params.game)));

// ---- Game catalogue (same paths and shapes as crates/server/src/catalogue.rs) ----------------

const gameParam = (ctx: Ctx) => decodeURIComponent(ctx.params.game);
route('GET', '/api/games', (ctx) => {
  const limit = Math.min(Math.max(Number(ctx.query.get('limit') ?? 50) || 50, 1), 50);
  return catalogue.list(ctx.query.get('after'), limit);
});
route('POST', '/api/games', async (ctx) => {
  const b = await ctx.json<{ name?: string; description?: string }>();
  ctx.res.statusCode = 201;
  return catalogue.create(b.name ?? '', b.description ?? '');
});
route('GET', '/api/games/:game', (ctx) => catalogue.page(gameParam(ctx)));
route('POST', '/api/games/:game/versions', async (ctx) => {
  const out = catalogue.addVersion(gameParam(ctx), await ctx.json());
  ctx.res.statusCode = 201;
  return out;
});
route('POST', '/api/games/:game/versions/:version/withdraw', (ctx) =>
  catalogue.withdraw(gameParam(ctx), decodeURIComponent(ctx.params.version)),
);
route('POST', '/api/games/:game/versions/:version/approve', (ctx) =>
  catalogue.approve(gameParam(ctx), decodeURIComponent(ctx.params.version)),
);
route('GET', '/api/admins', () => siteAdmins.list());
route('PUT', '/api/admins/:name', (ctx) => siteAdmins.add(decodeURIComponent(ctx.params.name)));
route('DELETE', '/api/admins/:name', (ctx) => siteAdmins.remove(decodeURIComponent(ctx.params.name)));
route('PUT', '/api/games/:game/owners/:name', (ctx) => catalogue.addOwner(gameParam(ctx), decodeURIComponent(ctx.params.name)));
route('DELETE', '/api/games/:game/owners/:name', (ctx) => catalogue.removeOwner(gameParam(ctx), decodeURIComponent(ctx.params.name)));

// Same paths, bodies and records as the server's upload API (see src/api/uploads.ts).
const uploadName = (ctx: Ctx) => {
  const name = ctx.query.get('name');
  if (!name) throw Object.assign(new Error('the name query parameter is required'), { status: 400 });
  return name;
};
route('GET', '/api/apworlds', () => store.apworldRecords());
route('PUT', '/api/apworlds', async (ctx) => {
  const name = uploadName(ctx);
  ctx.res.statusCode = 201;
  return store.addApWorld(name, await ctx.body());
});
route('PUT', '/api/yamls', async (ctx) => {
  const name = uploadName(ctx);
  ctx.res.statusCode = 201;
  return store.addYaml(name, await ctx.body());
});

// ---- Lobbies (same paths and shapes as the server's /api/lobbies) -----------------

const seatN = (ctx: Ctx) => Number(ctx.params.n);
route('POST', '/api/lobbies', async (ctx) => {
  const out = lobbyStub.create(await ctx.json());
  ctx.res.statusCode = 201;
  return out;
});
const header = (ctx: Ctx, name: string) => {
  const v = ctx.req.headers[name];
  return typeof v === 'string' ? v : undefined;
};
const caller = (ctx: Ctx): Caller => ({ secret: header(ctx, 'x-invite-secret'), guestKey: header(ctx, 'x-guest-key') });
const lobby = '/api/lobbies/:key';
route('GET', lobby, (ctx) => lobbyStub.get(caller(ctx), ctx.params.key));
route('POST', `${lobby}/seats/:n/claim`, async (ctx) => lobbyStub.claim(caller(ctx), ctx.params.key, seatN(ctx), await ctx.json()));
route('POST', `${lobby}/seats/:n/leave`, (ctx) => lobbyStub.leave(caller(ctx), ctx.params.key, seatN(ctx)));
route('PUT', `${lobby}/seats/:n/game`, async (ctx) => lobbyStub.setGame(caller(ctx), ctx.params.key, seatN(ctx), await ctx.json()));
route('GET', `${lobby}/seats/:n/options`, (ctx) => lobbyStub.options(caller(ctx), ctx.params.key, seatN(ctx)));
route('PUT', `${lobby}/seats/:n/options`, async (ctx) => lobbyStub.saveOptions(caller(ctx), ctx.params.key, seatN(ctx), await ctx.json()));
route('POST', `${lobby}/seats/:n/ready`, (ctx) => lobbyStub.ready(caller(ctx), ctx.params.key, seatN(ctx)));
route('POST', `${lobby}/seats/:n/unready`, (ctx) => lobbyStub.unready(caller(ctx), ctx.params.key, seatN(ctx)));
route('POST', `${lobby}/lock`, (ctx) => lobbyStub.setLocked(caller(ctx), ctx.params.key, true));
route('POST', `${lobby}/unlock`, (ctx) => lobbyStub.setLocked(caller(ctx), ctx.params.key, false));
route('POST', `${lobby}/generate`, (ctx) => lobbyStub.generate(caller(ctx), ctx.params.key));
// The stub has no world jobs of its own: this answers for the rooms lobbies make.
route('GET', '/api/worlds/:id', (ctx) => lobbyStub.world(decodeURIComponent(ctx.params.id)));

// ---- Rooms ---------------------------------------------------------------------------------

route('GET', '/api/rooms', () => store.listRooms());
route('GET', '/api/codes/:code', (ctx) => store.resolveCode(decodeURIComponent(ctx.params.code)));

route('POST', '/api/rooms/check', async (ctx) => {
  const req = await ctx.json<CreateRoomRequest>();
  return checkReadiness({ roomName: req.name, apworlds: req.apworlds, players: req.players, builtinGames: store.builtinGames() });
});

route('POST', '/api/rooms', async (ctx) => {
  const req = await ctx.json<CreateRoomRequest>();
  const r = checkReadiness({ roomName: req.name, apworlds: req.apworlds, players: req.players, builtinGames: store.builtinGames() });
  if (!r.ready) {
    ctx.res.statusCode = 422;
    return { error: 'The room is not ready to generate', checks: r.checks.filter((c) => c.level === 'error') };
  }
  ctx.res.statusCode = 201;
  return store.createRoom(req);
});

route('GET', '/api/rooms/:id', (ctx) => {
  const room = store.room(ctx.params.id);
  // Only an admin sees the admin key.
  const key = ctx.req.headers['x-admin-key'];
  return key === room.adminKey ? room : { ...room, adminKey: undefined };
});
route('GET', '/api/rooms/:id/feed', (ctx) => store.feed(ctx.params.id, Number(ctx.query.get('after') ?? 0)));
route('GET', '/api/rooms/:id/hints', (ctx) => store.hints(ctx.params.id));

route('GET', '/api/rooms/:id/stream', (ctx) => {
  store.room(ctx.params.id); // 404 before opening the stream
  ctx.res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache', Connection: 'keep-alive' });
  ctx.res.write(': connected\n\n');
  const off = subscribe(ctx.params.id, (item) => ctx.res.write(`id: ${item.seq}\nevent: feed\ndata: ${JSON.stringify(item)}\n\n`));
  const beat = setInterval(() => ctx.res.write(': beat\n\n'), 15000);
  ctx.req.on('close', () => {
    off();
    clearInterval(beat);
  });
  return STREAMING;
});

route('POST', '/api/rooms/:id/chat', async (ctx) => {
  const { slot, text } = await ctx.json<{ slot: number; text: string }>();
  return store.chat(ctx.params.id, slot, text);
});

route('POST', '/api/rooms/:id/hints/:hint', async (ctx) => {
  const { status } = await ctx.json<{ status: HintStatus }>();
  return store.setHintStatus(ctx.params.id, ctx.params.hint, status);
});

// ---- Admin ---------------------------------------------------------------------------------

route('GET', '/api/rooms/:id/admin/audit', (ctx) => {
  requireAdmin(ctx);
  return store.audit(ctx.params.id);
});
route('POST', '/api/rooms/:id/admin/items', async (ctx) => {
  requireAdmin(ctx);
  const { to, item, count } = await ctx.json<{ to: number; item: string; count?: number }>();
  store.admin.sendItem(ctx.params.id, to, item, Math.max(1, Math.min(99, count ?? 1)));
  return { ok: true };
});
route('POST', '/api/rooms/:id/admin/hints', async (ctx) => {
  requireAdmin(ctx);
  const { slot, item } = await ctx.json<{ slot: number; item: string }>();
  return store.admin.hint(ctx.params.id, slot, item);
});
for (const action of ['release', 'collect', 'kick'] as const) {
  route('POST', `/api/rooms/:id/admin/slots/:slot/${action}`, (ctx) => {
    requireAdmin(ctx);
    store.admin[action](ctx.params.id, slotParam(ctx));
    return { ok: true };
  });
}
route('PATCH', '/api/rooms/:id/admin/slots/:slot', async (ctx) => {
  requireAdmin(ctx);
  return store.admin.updateSlot(ctx.params.id, slotParam(ctx), await ctx.json());
});
route('POST', '/api/rooms/:id/admin/broadcast', async (ctx) => {
  requireAdmin(ctx);
  const { text } = await ctx.json<{ text: string }>();
  store.admin.broadcast(ctx.params.id, text);
  return { ok: true };
});
route('PATCH', '/api/rooms/:id/admin/rules', async (ctx) => {
  requireAdmin(ctx);
  return store.admin.updateRules(ctx.params.id, await ctx.json());
});
route('POST', '/api/rooms/:id/admin/state', async (ctx) => {
  requireAdmin(ctx);
  const { state } = await ctx.json<{ state: RoomState }>();
  store.admin.setState(ctx.params.id, state);
  return { ok: true };
});

// ---- Plumbing ------------------------------------------------------------------------------

const STREAMING = Symbol('streaming');
const utf8 = (b: Uint8Array) => new TextDecoder().decode(b);

// Plain Uint8Array (not Buffer) so the same handler also runs in a browser (see browser.ts).
function readBody(req: IncomingMessage): Promise<Uint8Array> {
  return new Promise((resolve, reject) => {
    const chunks: Uint8Array[] = [];
    req.on('data', (c: Uint8Array) => chunks.push(c));
    req.on('end', () => {
      const out = new Uint8Array(chunks.reduce((n, c) => n + c.length, 0));
      let at = 0;
      for (const c of chunks) {
        out.set(c, at);
        at += c.length;
      }
      resolve(out);
    });
    req.on('error', reject);
  });
}

/** Handles one request if it is for the API; returns false otherwise. Exported for tests. */
export async function handle(req: IncomingMessage, res: ServerResponse, passthrough?: RegExp): Promise<boolean> {
  const url = new URL(req.url ?? '/', 'http://localhost');
  if (!url.pathname.startsWith('/api/')) return false;
  // Paths a real server answers (see proxy.ts) go on to Vite's proxy.
  if (passthrough?.test(url.pathname)) return false;
  const send = (status: number, value: unknown) => {
    res.statusCode = status;
    res.setHeader('Content-Type', 'application/json');
    res.end(JSON.stringify(value));
  };
  let pathMatched = false;
  for (const r of routes) {
    const m = r.pattern.exec(url.pathname);
    if (!m) continue;
    pathMatched = true;
    if (r.method !== req.method) continue;
    const params = Object.fromEntries(r.keys.map((k, i) => [k, m[i + 1]]));
    let cached: Promise<Uint8Array> | undefined;
    const body = () => (cached ??= readBody(req));
    const ctx: Ctx = {
      req,
      res,
      params,
      query: url.searchParams,
      body,
      json: async <T,>() => {
        const b = await body();
        return (b.length ? JSON.parse(utf8(b)) : {}) as T;
      },
    };
    try {
      // A little latency so loading states are visible.
      await new Promise((ok) => setTimeout(ok, 120));
      const out = await r.handler(ctx);
      if (out !== STREAMING) send(res.statusCode && res.statusCode !== 200 ? res.statusCode : 200, out);
    } catch (e) {
      const status = e instanceof NotFound ? 404 : e instanceof Refused ? 400 : e instanceof Unprocessable ? 422 : ((e as { status?: number }).status ?? 500);
      send(status, { error: (e as Error).message });
    }
    return true;
  }
  send(pathMatched ? 405 : 404, { error: pathMatched ? 'Method not allowed' : 'No such endpoint' });
  return true;
}

/** The stub API as a Vite plugin. Paths matching `passthrough` are left to the proxy. */
export function mockApi(passthrough?: RegExp): Plugin {
  // Returns nothing on purpose: a function returned from configureServer runs as a post hook.
  const use = (server: { middlewares: { use: (fn: (req: IncomingMessage, res: ServerResponse, next: () => void) => void) => unknown } }): void => {
    server.middlewares.use((req, res, next) => {
      handle(req, res, passthrough).then((done) => done || next(), next);
    });
  };
  return {
    name: 'constellation-mock-api',
    configureServer: use,
    configurePreviewServer: use,
  };
}
