import { useEffect, useMemo, useState } from 'react';
import { Link, useParams } from 'react-router-dom';
import { api, HttpError, liveGames } from '../api/client';
import { searchGames, type Game } from '../api/catalogue';
import {
  allowedGames,
  canClaim,
  formValues,
  fromForm,
  generateBlockers,
  nameProblem,
  NAME_MAX,
  optionsToSave,
  seatGameKey,
  seatGameLabel,
  splitDecls,
  worldPhase,
  yourSeat,
  type FormValue,
  type Lobby,
  type OptionDecl,
  type Seat,
  type LobbyRoom,
} from '../api/lobby';
import { Card, CopyButton, Dropzone, Empty, useToast } from '../components/ui';
import { useLoad } from '../lib/live';

/** How often an open lobby is read again, so other players' changes show. */
const LOBBY_POLL_MS = 3000;

/** Runs a lobby action and shows the lobby it answers with; a refusal becomes a toast. */
type Act = (go: () => Promise<Lobby>) => Promise<boolean>;

export function LobbyPage() {
  const { id = '' } = useParams();
  const toast = useToast();
  const lobby = useLoad<Lobby>(() => api.lobby.get(id), [id]);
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
      <div className="center-msg">
        <h1>{missing ? 'No such lobby' : 'Could not load the lobby'}</h1>
        <p className="muted">{missing ? 'Check the link you were given.' : lobby.error.message}</p>
        <Link to="/" className="btn">
          Home
        </Link>
      </div>
    );
  }
  if (!lobby.data) return <Empty>Loading…</Empty>;
  return <LobbyView lobby={lobby.data} games={games.data} act={act} />;
}

export function LobbyView({ lobby, games, act }: { lobby: Lobby; games: Game[] | undefined; act: Act }) {
  const mine = yourSeat(lobby);
  const free = lobby.seats.some((s) => s.player === null);
  return (
    <div className="lobby">
      <div className="page-head">
        <div>
          <h1>Lobby</h1>
          <p className="muted">
            Hosted by {lobby.host}. {lobby.state === 'open' ? 'Each player takes a seat, picks a game and says when they are ready.' : 'The host started the room.'}
          </p>
        </div>
      </div>
      {lobby.state === 'started' && lobby.world && <WorldState world={lobby.world} room={lobby.room} host={lobby.you_host} />}
      <div className="create-grid">
        <div>
          {lobby.state === 'open' && !mine && (
            <p className="callout" role="note">
              {free ? 'Take a free seat to join.' : 'Every seat is taken. The host can free one.'}
            </p>
          )}
          <Card title="Seats">
            <SeatTable lobby={lobby} act={act} />
          </Card>
          {mine && lobby.state === 'open' && <YourSeat lobby={lobby} seat={mine} games={games} act={act} />}
        </div>
        <div className="stack">
          {lobby.state === 'open' && <ShareBox id={lobby.id} />}
          {lobby.you_host && lobby.state === 'open' && <HostBox lobby={lobby} act={act} />}
          {lobby.state === 'open' && <RulesNote lobby={lobby} />}
        </div>
      </div>
    </div>
  );
}

const origin = () => (typeof window === 'undefined' ? '' : window.location.origin);

export function ShareBox({ id }: { id: string }) {
  const link = `${origin()}/lobby/${id}`;
  return (
    <Card title="Invite players">
      <p className="muted small">Send this link to the people you play with.</p>
      <div className="share-line">
        <input className="grow" readOnly value={link} aria-label="Lobby link" onFocus={(e) => e.target.select()} />
        <CopyButton text={link} />
      </div>
    </Card>
  );
}

function RulesNote({ lobby }: { lobby: Lobby }) {
  if (!lobby.seats.some((s) => s.fixed === null)) return null;
  const games = lobby.rules.games;
  return (
    <Card title="Open seats">
      <p className="small">{games === null ? 'Players may pick any game in the catalogue.' : `Players may pick from: ${games.join(', ')}.`}</p>
      <p className="small muted">{lobby.rules.uploads ? 'They may also upload their own game file.' : 'Uploading your own game file is off.'}</p>
    </Card>
  );
}

export function SeatTable({ lobby, act }: { lobby: Lobby; act: Act }) {
  const [busy, setBusy] = useState(false);
  const run = (go: () => Promise<Lobby>) => {
    setBusy(true);
    void act(go).finally(() => setBusy(false));
  };
  const open = lobby.state === 'open';
  return (
    <div className="table-wrap">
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
              <td>{s.fixed ?? <span className="muted">Open</span>}</td>
              <td>
                {s.player === null ? (
                  <span className="muted">Free</span>
                ) : (
                  <>
                    {s.player}
                    {s.you && <span className="you">you</span>}
                    {s.player === lobby.host && <span className="muted small"> (host)</span>}
                    {s.name && s.name !== s.player && <div className="muted small">plays as {s.name}</div>}
                  </>
                )}
              </td>
              <td>{seatGameLabel(s) ?? <span className="muted">{s.player ? 'Not yet' : ''}</span>}</td>
              <td>{s.ready ? <span className="pill pill-ready">✓ Ready</span> : s.player ? <span className="muted small">Not ready</span> : null}</td>
              <td className="col-actions">
                {canClaim(lobby, s) && (
                  <button type="button" className="btn btn-primary btn-small" disabled={busy} onClick={() => run(() => api.lobby.claim(lobby.id, s.n))}>
                    Claim
                  </button>
                )}
                {open && s.you && (
                  <button type="button" className="btn btn-ghost btn-small" disabled={busy} onClick={() => run(() => api.lobby.leave(lobby.id, s.n))}>
                    Leave seat
                  </button>
                )}
                {open && lobby.you_host && !s.you && s.player !== null && (
                  <button type="button" className="btn btn-ghost btn-small" disabled={busy} onClick={() => run(() => api.lobby.leave(lobby.id, s.n))}>
                    Free seat
                  </button>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function HostBox({ lobby, act }: { lobby: Lobby; act: Act }) {
  const [busy, setBusy] = useState(false);
  const blockers = generateBlockers(lobby);
  return (
    <Card title="Make the room">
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
        onClick={() => {
          setBusy(true);
          void act(() => api.lobby.generate(lobby.id)).finally(() => setBusy(false));
        }}
      >
        Generate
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
      <div className="callout ok lobby-world">
        <p>
          <strong>The room is ready.</strong> Connect your game to <code>{room?.address}</code>
        </p>
        {host && (
          <Link to={`/rooms/${encodeURIComponent(world)}`} className="btn btn-primary">
            Go to the room
          </Link>
        )}
      </div>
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

/** Your seat: its game, connection name and options, loaded for the game it has. */
function YourSeat({ lobby, seat, games, act }: { lobby: Lobby; seat: Seat; games: Game[] | undefined; act: Act }) {
  const gameKey = seatGameKey(seat);
  const [decls, setDecls] = useState<{ key: string; list?: OptionDecl[]; error?: string }>({ key: '' });
  useEffect(() => {
    if (!gameKey) return;
    let stop = false;
    api.lobby.options(lobby.id, seat.n).then(
      (o) => !stop && setDecls({ key: gameKey, list: o.options }),
      (e: Error) => !stop && setDecls({ key: gameKey, error: e.message }),
    );
    return () => {
      stop = true;
    };
  }, [lobby.id, seat.n, gameKey]);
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
  const [name, setName] = useState(seat.name);
  const [form, setForm] = useState<Record<string, FormValue>>(() => formValues(decls ?? [], seat.options));
  const [busy, setBusy] = useState(false);
  const locked = seat.ready || lobby.state !== 'open';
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
  const save = () => api.lobby.saveOptions(lobby.id, seat.n, name, saved.options);
  const blocked = problem ?? (saved.errors.length > 0 ? `Fix the options marked in red first.` : null);

  return (
    <Card title={`Your seat (seat ${seat.n})`}>
      {locked && seat.ready && <p className="callout" role="note">You are ready. Unready to change things.</p>}
      <fieldset className="plain" disabled={locked || busy}>
        <GamePicker lobby={lobby} seat={seat} games={games} act={act} />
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
      <div className="lobby-foot">
        {!locked && (
          <button type="button" className="btn" disabled={busy || !dirty || blocked !== null} onClick={() => void run([save])}>
            {dirty ? 'Save' : 'Saved'}
          </button>
        )}
        {seat.ready ? (
          <button type="button" className="btn" disabled={busy || lobby.state !== 'open'} onClick={() => void run([() => api.lobby.unready(lobby.id, seat.n)])}>
            Unready
          </button>
        ) : (
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy || !seat.game || !decls || blocked !== null}
            onClick={() => {
              if (blocked) toast(blocked, 'error');
              else void run(dirty ? [save, () => api.lobby.ready(lobby.id, seat.n)] : [() => api.lobby.ready(lobby.id, seat.n)]);
            }}
          >
            Ready
          </button>
        )}
      </div>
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

/** An open seat's game: search the catalogue (within the rules) or upload a file. A fixed seat only shows its game. */
export function GamePicker({ lobby, seat, games, act }: { lobby: Lobby; seat: Seat; games: Game[] | undefined; act: Act }) {
  const [changing, setChanging] = useState(false);
  const [query, setQuery] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const label = seatGameLabel(seat);

  if (seat.fixed !== null)
    return (
      <p className="small">
        The host set this seat's game: <strong>{label ?? seat.fixed}</strong>
      </p>
    );

  const pick = (go: () => Promise<Lobby>) => {
    setBusy(true);
    setError(undefined);
    go().then(
      (l) => act(() => Promise.resolve(l)).then(() => setChanging(false)),
      (e: Error) => setError(e.message),
    ).finally(() => setBusy(false));
  };
  const upload = (files: File[]) => {
    const f = files[0];
    if (!f) return;
    pick(() => api.uploadApWorld(f).then((w) => api.lobby.setGame(lobby.id, seat.n, { upload: w.id })));
  };

  if (label && !changing)
    return (
      <div className="field">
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
      </div>
    );

  const shown = searchGames(allowedGames(games ?? [], lobby.rules), query);
  return (
    <div className="field lobby-picker">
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
              <button type="button" className="btn btn-small" disabled={busy} onClick={() => pick(() => api.lobby.setGame(lobby.id, seat.n, { catalogue: g.name }))}>
                Pick
              </button>
            </li>
          ))}
        </ul>
      )}
      {lobby.rules.uploads && (
        <Dropzone accept=".apworld" onFiles={upload} title="Or drop your own .apworld file here" hint="or click to choose it" />
      )}
      {busy && <p className="muted small">Reading the game…</p>}
      {error && <p className="callout error small">{error}</p>}
      {changing && (
        <button type="button" className="btn btn-ghost btn-small" onClick={() => setChanging(false)}>
          Keep {label}
        </button>
      )}
    </div>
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
    <div className="options">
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
    </div>
  );
}

export function OptionField({ decl: d, value, onChange }: { decl: OptionDecl; value: FormValue; onChange: (v: FormValue) => void }) {
  const parsed = fromForm(d, value);
  const help = d.help ? <span className="muted small opt-help">{d.help}</span> : null;
  const err = !parsed.ok ? <span className="error-text small">{d.label}: {parsed.error}</span> : null;
  const id = `opt-${d.key}`;

  if (d.kind === 'toggle')
    return (
      <div className="field">
        <label className="check">
          <input type="checkbox" checked={value === true} onChange={(e) => onChange(e.target.checked)} />
          <strong>{d.label}</strong>
        </label>
        {help}
      </div>
    );

  if ((d.kind === 'set' || d.kind === 'list') && d.valid) {
    const on = Array.isArray(value) ? (value as string[]) : [];
    return (
      <fieldset className="field plain">
        <legend className="opt-label">{d.label}</legend>
        <div className="game-checks">
          {d.valid.map((v) => (
            <label key={v} className="check">
              <input
                type="checkbox"
                checked={on.includes(v)}
                onChange={(e) => onChange(e.target.checked ? [...on, v] : on.filter((x) => x !== v))}
              />
              {v}
            </label>
          ))}
        </div>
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
        <div className="opt-pair">
          <select id={id} value={d.choices.includes(text) ? text : ''} onChange={(e) => e.target.value && onChange(e.target.value)}>
            <option value="">Your own value</option>
            {d.choices.map((c) => (
              <option key={c} value={c}>
                {c}
              </option>
            ))}
          </select>
          <input value={text} onChange={(e) => onChange(e.target.value)} aria-label={`${d.label}, your own value`} />
        </div>
      );
      break;
    case 'range':
      input = <input id={id} type="number" min={d.min} max={d.max} step={1} value={text} onChange={(e) => onChange(e.target.value)} />;
      break;
    case 'named_range': {
      const named = Object.entries(d.names).find(([, n]) => String(n) === text.trim())?.[0] ?? '';
      input = (
        <div className="opt-pair">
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
        </div>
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
    <div className="field">
      <label htmlFor={id} className="opt-label">
        {d.label}
      </label>
      {input}
      {note && <span className="muted small">{note}</span>}
      {help}
      {err}
    </div>
  );
}
