import { createContext, useContext, useEffect, useMemo, useState } from 'react';
import { Link, useLocation, useParams } from 'react-router-dom';
import { loadAccount, useAccount } from '../api/account';
import { api, HttpError, liveGames, liveRooms } from '../api/client';
import { searchGames, type Game } from '../api/catalogue';
import {
  allowedGames,
  canClaim,
  formValues,
  fromForm,
  generateBlockers,
  joinPath,
  nameProblem,
  NAME_MAX,
  newestLobby,
  optionsToSave,
  secretFromHash,
  seatGameKey,
  seatGameLabel,
  splitDecls,
  worldPhase,
  yourSeat,
  type FormValue,
  type Lobby,
  type LobbyRef,
  type OptionDecl,
  type Seat,
  type LobbyRoom,
} from '../api/lobby';
import { Card, CopyButton, Empty, useToast } from '../components/ui';
import { useLoad } from '../lib/live';

/** How often an open lobby is read again, so other players' changes show. */
const LOBBY_POLL_MS = 3000;

/** Runs a lobby action and shows the lobby it answers with; a refusal becomes a toast. */
type Act = (go: () => Promise<Lobby>) => Promise<boolean>;

/** The invite secret every lobby call sends; the page gets it from the link's fragment. */
const InviteSecret = createContext('');
const useLobbyRef = (lobby: Pick<Lobby, 'key'>): LobbyRef => ({ key: lobby.key, secret: useContext(InviteSecret) });

export function LobbyPage() {
  const { key = '' } = useParams();
  const secret = secretFromHash(useLocation().hash);
  const toast = useToast();
  const account = useAccount();
  useEffect(() => {
    if (liveRooms && !account.known) void loadAccount();
  }, [account.known]);
  // Without a session a visitor is a guest: the stub (not live) always has an account.
  const guest = liveRooms && account.known && !account.name;
  const lobby = useLoad<Lobby>(() => api.lobby.get({ key, secret }), [key, secret], newestLobby);
  const games = useLoad<Game[]>(() => liveGames(), []);
  // Keep reading while the lobby is open, and after the start until its room runs or fails.
  const open = lobby.data?.state === 'open' || (lobby.data?.state === 'started' && worldPhase(lobby.data.room) === 'waiting');
  useEffect(() => {
    if (!open) return;
    const t = setInterval(lobby.reload, LOBBY_POLL_MS);
    return () => clearInterval(t);
  }, [open, lobby.reload]);

  const act: Act = (go) =>
    go().then(
      (l) => {
        lobby.setData(l);
        return true;
      },
      (e: Error) => {
        toast(e.message, 'error');
        lobby.reload();
        return false;
      },
    );

  if (lobby.error && !lobby.data) {
    const missing = lobby.error instanceof HttpError && lobby.error.status === 404;
    return (
      <section className="center-msg">
        <h1>{missing ? 'No such lobby' : 'Could not load the lobby'}</h1>
        <p className="muted">{missing ? 'Check the whole link you were given, including everything after the #.' : lobby.error.message}</p>
        <Link to="/" className="btn">
          Home
        </Link>
      </section>
    );
  }
  if (!lobby.data) return <Empty>Loading…</Empty>;
  return (
    <InviteSecret.Provider value={secret}>
      <LobbyView lobby={lobby.data} games={games.data} act={act} guest={guest} />
    </InviteSecret.Provider>
  );
}

export function LobbyView({ lobby, games, act, guest = false }: { lobby: Lobby; games: Game[] | undefined; act: Act; guest?: boolean }) {
  const mine = yourSeat(lobby);
  const [editing, setEditing] = useState<number>();
  const free = lobby.seats.some((s) => s.player === null);
  return (
    <>
      <header className="lobby-head">
        <h1>Lobby</h1>
        <p className="muted">
          Hosted by {lobby.host}. {lobby.state === 'open' ? 'Each player takes a seat, picks a game and says when they are ready.' : 'The host made the multiworld.'}
        </p>
      </header>
      {lobby.error && lobby.state === 'open' && (
        <p className="callout error" role="alert">
          <strong>The last generate failed.</strong> {lobby.error}
        </p>
      )}
      {lobby.state === 'started' && lobby.world && <WorldState world={lobby.world} room={lobby.room} host={lobby.you_host} />}
      <section className="create-grid">
        <section>
          {lobby.state === 'open' && !mine && (
            <p className="callout" role="note">
              {free ? 'Take a free seat to join.' : 'Every seat is taken. The host can free one.'}
            </p>
          )}
          <Card title="Seats">
            <SeatTable lobby={lobby} act={act} guest={guest} onEdit={setEditing} />
          </Card>
          {lobby.state === 'open' && <SeatEditor lobby={lobby} mine={mine} editing={editing} onEdit={setEditing} games={games} act={act} />}
        </section>
        <aside className="stack">
          {lobby.state === 'open' && lobby.you_host && lobby.invite_secret && <ShareBox lobbyKey={lobby.key} secret={lobby.invite_secret} />}
          {lobby.you_host && lobby.state === 'open' && <HostBox lobby={lobby} act={act} />}
          {lobby.state === 'open' && <RulesNote lobby={lobby} />}
        </aside>
      </section>
    </>
  );
}

const origin = () => (typeof window === 'undefined' ? '' : window.location.origin);

export function ShareBox({ lobbyKey, secret }: { lobbyKey: string; secret: string }) {
  const link = `${origin()}${joinPath(lobbyKey, secret)}`;
  return (
    <Card title="Invite players">
      <p className="muted small">Send this link to the people you play with. Anyone who has it can join, with or without an account.</p>
      <p className="share-line">
        <input className="grow" readOnly value={link} aria-label="Lobby link" onFocus={(e) => e.target.select()} />
        <CopyButton text={link} />
      </p>
    </Card>
  );
}

function RulesNote({ lobby }: { lobby: Lobby }) {
  if (!lobby.seats.some((s) => s.fixed === null)) return null;
  const games = lobby.rules.games;
  return (
    <Card title="Player's-choice seats">
      <p className="small">{games === null ? 'Players may pick any game in the catalogue.' : `Players may pick from: ${games.join(', ')}.`}</p>
    </Card>
  );
}

export function SeatTable({ lobby, act, guest = false, onEdit }: { lobby: Lobby; act: Act; guest?: boolean; onEdit?: (n: number) => void }) {
  const ref = useLobbyRef(lobby);
  const [busy, setBusy] = useState(false);
  const [guestName, setGuestName] = useState('');
  const nameError = guest ? nameProblem(guestName) : null;
  const run = (go: () => Promise<Lobby>) => {
    setBusy(true);
    void act(go).finally(() => setBusy(false));
  };
  const open = lobby.state === 'open';
  return (
    <>
      {guest && open && !yourSeat(lobby) && (
        <label className="field field-narrow">
          <span>Your name</span>
          <input value={guestName} maxLength={NAME_MAX} onChange={(e) => setGuestName(e.target.value)} />
          <span className="muted small">Shown to the other players, and the name your game connects with. Up to {NAME_MAX} characters.</span>
        </label>
      )}
      <section className="table-wrap">
      <table className="table lobby-seats">
        <thead>
          <tr>
            <th>Seat</th>
            <th>Game</th>
            <th>Player</th>
            <th>Picked</th>
            <th>Ready</th>
            <th className="col-actions" aria-label="Actions" />
          </tr>
        </thead>
        <tbody>
          {lobby.seats.map((s) => (
            <tr key={s.n} className={s.you ? 'is-me' : ''}>
              <td>
                <span className="slot-no">{s.n}</span>
              </td>
              <td>{s.fixed ?? <span className="muted">Player's choice</span>}</td>
              <td>
                {s.player === null ? (
                  <span className="muted">Free</span>
                ) : (
                  <>
                    {s.player}
                    {s.you && <span className="you">you</span>}
                    {s.player === lobby.host && <span className="muted small"> (host)</span>}
                    {s.name && s.name !== s.player && <p className="muted small">plays as {s.name}</p>}
                  </>
                )}
              </td>
              <td>{seatGameLabel(s) ?? <span className="muted">{s.player ? 'Not yet' : ''}</span>}</td>
              <td>{s.ready ? <span className="pill pill-ready">✓ Ready</span> : s.player ? <span className="muted small">Not ready</span> : null}</td>
              <td className="col-actions">
                {canClaim(lobby, s) && (
                  <button type="button" className="btn btn-primary btn-small" disabled={busy || nameError !== null} onClick={() => run(() => api.lobby.claim(ref, s.n, guest ? guestName : undefined))}>
                    Claim
                  </button>
                )}
                {open && s.you && (
                  <button type="button" className="btn btn-ghost btn-small" disabled={busy} onClick={() => run(() => api.lobby.leave(ref, s.n))}>
                    Leave seat
                  </button>
                )}
                {open && lobby.you_host && !s.you && s.player !== null && (
                  <button type="button" className="btn btn-ghost btn-small" disabled={busy} onClick={() => run(() => api.lobby.leave(ref, s.n))}>
                    Free seat
                  </button>
                )}
                {open && onEdit && lobby.you_host && !s.you && s.player !== null && !s.ready && (
                  <button type="button" className="btn btn-ghost btn-small" onClick={() => onEdit(s.n)}>
                    Edit options
                  </button>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      </section>
    </>
  );
}

export function HostBox({ lobby, act }: { lobby: Lobby; act: Act }) {
  const ref = useLobbyRef(lobby);
  const [busy, setBusy] = useState(false);
  const run = (go: () => Promise<Lobby>) => {
    setBusy(true);
    void act(go).finally(() => setBusy(false));
  };
  const blockers = generateBlockers(lobby);
  return (
    <Card title="Make the multiworld">
      {blockers.length > 0 ? (
        <ul className="lobby-reasons small">
          {blockers.map((b) => (
            <li key={b}>{b}</li>
          ))}
        </ul>
      ) : (
        <p className="small">Everyone is ready.</p>
      )}
      <button
        type="button"
        className="btn btn-primary btn-block"
        disabled={busy || blockers.length > 0}
        onClick={() => run(() => api.lobby.generate(ref))}
      >
        Generate
      </button>
      <p className="small muted">
        {lobby.options_locked
          ? 'Options are locked: players cannot change them or unready. You can still edit any seat that is not ready.'
          : 'Lock the options to stop players changing them or unreadying.'}
      </p>
      <button type="button" className="btn btn-block" disabled={busy} onClick={() => run(() => (lobby.options_locked ? api.lobby.unlock(ref) : api.lobby.lock(ref)))}>
        {lobby.options_locked ? 'Unlock options' : 'Lock options'}
      </button>
    </Card>
  );
}

/**
 * Where the room is, for every player: the lobby view carries it (only the host may read the
 * world itself), and the page keeps reading the lobby until the room runs. The host also gets
 * a link to the room page.
 */
export function WorldState({ world, room, host }: { world: string; room: LobbyRoom | null | undefined; host: boolean }) {
  const phase = worldPhase(room);
  if (phase === 'ready')
    return (
      <section className="callout ok lobby-world">
        <p>
          <strong>The room is ready.</strong> Connect your game to <code>{room?.address}</code>
        </p>
        {host && (
          <Link to={`/rooms/${encodeURIComponent(world)}`} className="btn btn-primary">
            Go to the room
          </Link>
        )}
      </section>
    );
  if (phase === 'failed')
    return (
      <p className="callout error lobby-world">
        <strong>Making the room failed.</strong> {room?.error ?? 'No reason was given.'}
      </p>
    );
  return (
    <p className="callout lobby-world">
      <span>
        <span className="spinner" aria-hidden />
        Making the room. This can take a minute or two.
      </span>
    </p>
  );
}

// ---- Your seat ---------------------------------------------------------------------------------

/** The seat being edited: yours, or (for the host) another player's seat chosen in the table. */
function SeatEditor({ lobby, mine, editing, onEdit, games, act }: { lobby: Lobby; mine: Seat | undefined; editing: number | undefined; onEdit: (n: number | undefined) => void; games: Game[] | undefined; act: Act }) {
  const other = lobby.you_host ? lobby.seats.find((s) => s.n === editing && s.player !== null && !s.you && !s.ready) : undefined;
  const seat = other ?? mine;
  return (
    <>
      {other && mine && (
        <button type="button" className="btn btn-ghost btn-small" onClick={() => onEdit(undefined)}>
          Back to my seat
        </button>
      )}
      {seat && <YourSeat lobby={lobby} seat={seat} games={games} act={act} />}
    </>
  );
}

/** A seat's game, connection name and options, loaded for the game it has. */
function YourSeat({ lobby, seat, games, act }: { lobby: Lobby; seat: Seat; games: Game[] | undefined; act: Act }) {
  const ref = useLobbyRef(lobby);
  const gameKey = seatGameKey(seat);
  const [decls, setDecls] = useState<{ key: string; list?: OptionDecl[]; error?: string }>({ key: '' });
  useEffect(() => {
    if (!gameKey) return;
    let stop = false;
    api.lobby.options(ref, seat.n).then(
      (o) => !stop && setDecls({ key: gameKey, list: o.options }),
      (e: Error) => !stop && setDecls({ key: gameKey, error: e.message }),
    );
    return () => {
      stop = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ref.key, ref.secret, seat.n, gameKey]);
  const current = decls.key === gameKey ? decls : { key: gameKey };
  return (
    <SeatForm
      key={`${seat.n}:${gameKey}:${current.list ? 'y' : 'n'}`}
      lobby={lobby}
      seat={seat}
      games={games}
      decls={current.list}
      declsError={current.error}
      act={act}
    />
  );
}

export function SeatForm({
  lobby,
  seat,
  games,
  decls,
  declsError,
  act,
}: {
  lobby: Lobby;
  seat: Seat;
  games: Game[] | undefined;
  /** Undefined while loading, or when the seat has no game. */
  decls: OptionDecl[] | undefined;
  declsError?: string;
  act: Act;
}) {
  const toast = useToast();
  const ref = useLobbyRef(lobby);
  const [name, setName] = useState(seat.name);
  const [form, setForm] = useState<Record<string, FormValue>>(() => formValues(decls ?? [], seat.options));
  const [busy, setBusy] = useState(false);
  // Holders edit while unlocked and not ready; the host may edit any held seat that is not ready.
  const locked = seat.ready || lobby.state !== 'open' || (lobby.options_locked && !lobby.you_host);
  const mineSeat = seat.you;
  const saved = useMemo(() => optionsToSave(decls ?? [], form), [decls, form]);
  const dirty = name !== seat.name || !sameOptions(saved.options, seat.options);
  const problem = nameProblem(name);

  const run = async (steps: (() => Promise<Lobby>)[]) => {
    setBusy(true);
    try {
      for (const s of steps) if (!(await act(s))) return;
    } finally {
      setBusy(false);
    }
  };
  const save = () => api.lobby.saveOptions(ref, seat.n, name, saved.options);
  const blocked = problem ?? (saved.errors.length > 0 ? `Fix the options marked in red first.` : null);

  return (
    <Card title={mineSeat ? `Your seat (seat ${seat.n})` : `Seat ${seat.n}, ${seat.player}`}>
      {seat.ready && <p className="callout" role="note">{mineSeat ? 'You are ready. Unready to change things.' : 'This player is ready.'}</p>}
      {lobby.options_locked && !seat.ready && <p className="callout" role="note">{lobby.you_host ? 'Options are locked for players. You can still edit this seat.' : 'The host locked the options.'}</p>}
      <fieldset className="plain" disabled={locked || busy}>
        <GamePicker lobby={lobby} seat={seat} games={games} act={act} canPick={mineSeat && !lobby.options_locked} />
        <label className="field">
          <span>Connection name</span>
          <input value={name} maxLength={NAME_MAX} onChange={(e) => setName(e.target.value)} />
          <span className="muted small">The name your game connects with. Up to {NAME_MAX} characters.</span>
        </label>
        {seat.game && !decls && !declsError && <p className="muted small">Loading the game's options…</p>}
        {declsError && <p className="error-text small">Could not load the game's options: {declsError}</p>}
        {decls && <OptionsForm decls={decls} values={form} onChange={(key, v) => setForm((f) => ({ ...f, [key]: v }))} />}
      </fieldset>
      {problem && !locked && <p className="error-text small">{problem}</p>}
      <footer className="lobby-foot">
        {!locked && (
          <button type="button" className="btn" disabled={busy || !dirty || blocked !== null} onClick={() => void run([save])}>
            {dirty ? 'Save' : 'Saved'}
          </button>
        )}
        {!mineSeat ? null : seat.ready ? (
          <button type="button" className="btn" disabled={busy || lobby.state !== 'open' || lobby.options_locked} onClick={() => void run([() => api.lobby.unready(ref, seat.n)])}>
            Unready
          </button>
        ) : (
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy || !seat.game || !decls || blocked !== null}
            onClick={() => {
              if (blocked) toast(blocked, 'error');
              else void run(dirty ? [save, () => api.lobby.ready(ref, seat.n)] : [() => api.lobby.ready(ref, seat.n)]);
            }}
          >
            Ready
          </button>
        )}
      </footer>
      {!seat.game && !locked && <p className="muted small">Pick a game, then say you are ready.</p>}
      {blocked && !problem && !locked && <p className="error-text small">{blocked}</p>}
    </Card>
  );
}

function sameOptions(a: Record<string, unknown>, b: Record<string, unknown>): boolean {
  const ka = Object.keys(a).sort();
  const kb = Object.keys(b).sort();
  return ka.length === kb.length && ka.every((k, i) => k === kb[i] && JSON.stringify(a[k]) === JSON.stringify(b[k]));
}

/** A player's-choice seat's game: search the catalogue (within the rules). A fixed seat, or one you may not change, only shows its game. */
export function GamePicker({ lobby, seat, games, act, canPick = true }: { lobby: Lobby; seat: Seat; games: Game[] | undefined; act: Act; canPick?: boolean }) {
  const ref = useLobbyRef(lobby);
  const [changing, setChanging] = useState(false);
  const [query, setQuery] = useState('');
  const [busy, setBusy] = useState(false);
  const label = seatGameLabel(seat);

  if (seat.fixed !== null)
    return (
      <p className="small">
        The host set this seat's game: <strong>{label ?? seat.fixed}</strong>
      </p>
    );
  if (!canPick)
    return (
      <p className="small">
        Game: <strong>{label ?? 'not picked yet'}</strong>
      </p>
    );

  const pick = (name: string) => {
    setBusy(true);
    void act(() => api.lobby.setGame(ref, seat.n, name))
      .then((ok) => ok && setChanging(false))
      .finally(() => setBusy(false));
  };

  if (label && !changing)
    return (
      <section className="field">
        <span>Game</span>
        <p className="lobby-picked">
          <strong>{label}</strong>
          {!seat.ready && (
            <button type="button" className="btn btn-ghost btn-small" onClick={() => setChanging(true)}>
              Change
            </button>
          )}
        </p>
        {!seat.ready && <span className="muted small">Changing the game clears its options.</span>}
      </section>
    );

  const shown = searchGames(allowedGames(games ?? [], lobby.rules), query);
  return (
    <section className="field lobby-picker">
      <span>Pick your game</span>
      <input type="search" value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Search by name" aria-label="Search games by name" />
      {!games ? (
        <p className="muted small">Loading games…</p>
      ) : shown.length === 0 ? (
        <p className="muted small">{query.trim() ? `No game matches “${query.trim()}”.` : 'No game you may pick has a live version.'}</p>
      ) : (
        <ul className="pick-list">
          {shown.map((g) => (
            <li key={g.name}>
              <span>
                {g.name}
                {g.description && <span className="muted small"> {g.description}</span>}
              </span>
              <button type="button" className="btn btn-small" disabled={busy} onClick={() => pick(g.name)}>
                Pick
              </button>
            </li>
          ))}
        </ul>
      )}
      {changing && (
        <button type="button" className="btn btn-ghost btn-small" onClick={() => setChanging(false)}>
          Keep {label}
        </button>
      )}
    </section>
  );
}

// ---- Options -----------------------------------------------------------------------------------

/** The game's options: the simple ones first, the rest under "More options". */
export function OptionsForm({
  decls,
  values,
  onChange,
}: {
  decls: OptionDecl[];
  values: Record<string, FormValue>;
  onChange: (key: string, v: FormValue) => void;
}) {
  const { simple, more } = splitDecls(decls);
  if (decls.length === 0) return <p className="muted small">This game has no options to set.</p>;
  return (
    <>
      {simple.map((d) => (
        <OptionField key={d.key} decl={d} value={values[d.key]} onChange={(v) => onChange(d.key, v)} />
      ))}
      {more.length > 0 && (
        <details className="more-options" open={simple.length === 0}>
          <summary>
            More options <span className="count">{more.length}</span>
          </summary>
          {more.map((d) => (
            <OptionField key={d.key} decl={d} value={values[d.key]} onChange={(v) => onChange(d.key, v)} />
          ))}
        </details>
      )}
    </>
  );
}

export function OptionField({ decl: d, value, onChange }: { decl: OptionDecl; value: FormValue; onChange: (v: FormValue) => void }) {
  const parsed = fromForm(d, value);
  const help = d.help ? <span className="muted small opt-help">{d.help}</span> : null;
  const err = !parsed.ok ? <span className="error-text small">{d.label}: {parsed.error}</span> : null;
  const id = `opt-${d.key}`;

  if (d.kind === 'toggle')
    return (
      <section className="field">
        <label className="check">
          <input type="checkbox" checked={value === true} onChange={(e) => onChange(e.target.checked)} />
          <strong>{d.label}</strong>
        </label>
        {help}
      </section>
    );

  if ((d.kind === 'set' || d.kind === 'list') && d.valid) {
    const on = Array.isArray(value) ? (value as string[]) : [];
    return (
      <fieldset className="field plain">
        <legend className="opt-label">{d.label}</legend>
        <ul className="game-checks">
          {d.valid.map((v) => (
            <li key={v}>
              <label className="check">
                <input
                  type="checkbox"
                  checked={on.includes(v)}
                  onChange={(e) => onChange(e.target.checked ? [...on, v] : on.filter((x) => x !== v))}
                />
                {v}
              </label>
            </li>
          ))}
        </ul>
        {help}
      </fieldset>
    );
  }

  const text = typeof value === 'string' ? value : '';
  let input;
  switch (d.kind) {
    case 'choice':
      input = (
        <select id={id} value={text} onChange={(e) => onChange(e.target.value)}>
          {!d.choices.includes(text) && <option value={text}>{text || 'Pick one'}</option>}
          {d.choices.map((c) => (
            <option key={c} value={c}>
              {c}
            </option>
          ))}
        </select>
      );
      break;
    case 'text_choice':
      input = (
        <span className="opt-pair">
          <select id={id} value={d.choices.includes(text) ? text : ''} onChange={(e) => e.target.value && onChange(e.target.value)}>
            <option value="">Your own value</option>
            {d.choices.map((c) => (
              <option key={c} value={c}>
                {c}
              </option>
            ))}
          </select>
          <input value={text} onChange={(e) => onChange(e.target.value)} aria-label={`${d.label}, your own value`} />
        </span>
      );
      break;
    case 'range':
      input = <input id={id} type="number" min={d.min} max={d.max} step={1} value={text} onChange={(e) => onChange(e.target.value)} />;
      break;
    case 'named_range': {
      const named = Object.entries(d.names).find(([, n]) => String(n) === text.trim())?.[0] ?? '';
      input = (
        <span className="opt-pair">
          <input
            id={id}
            type="number"
            step={1}
            min={Math.min(d.min, ...Object.values(d.names))}
            max={Math.max(d.max, ...Object.values(d.names))}
            value={text}
            onChange={(e) => onChange(e.target.value)}
          />
          <select value={named} onChange={(e) => e.target.value && onChange(String(d.names[e.target.value]))} aria-label={`${d.label}, named values`}>
            <option value="">{named ? '' : 'Named values'}</option>
            {Object.entries(d.names).map(([k, n]) => (
              <option key={k} value={k}>
                {`${k} (${n})`}
              </option>
            ))}
          </select>
        </span>
      );
      break;
    }
    case 'set':
    case 'list':
      input = <input id={id} value={text} placeholder="first, second, third" onChange={(e) => onChange(e.target.value)} />;
      break;
    case 'dict':
      input = <textarea id={id} className="mono" rows={4} value={text} onChange={(e) => onChange(e.target.value)} spellCheck={false} />;
      break;
    case 'text':
      input = <input id={id} value={text} onChange={(e) => onChange(e.target.value)} />;
      break;
    case 'other':
      input = <code className="opt-other">{JSON.stringify(value)}</code>;
      break;
  }
  const note =
    d.kind === 'range' || d.kind === 'named_range'
      ? `From ${d.min} to ${d.max}.`
      : (d.kind === 'set' || d.kind === 'list')
        ? 'Separate them with commas.'
        : d.kind === 'dict'
          ? 'Written as JSON.'
          : d.kind === 'other'
            ? 'This one cannot be changed here; the game uses this value.'
            : null;
  return (
    <section className="field">
      <label htmlFor={id} className="opt-label">
        {d.label}
      </label>
      {input}
      {note && <span className="muted small">{note}</span>}
      {help}
      {err}
    </section>
  );
}
