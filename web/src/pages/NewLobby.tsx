import { useEffect, useState } from 'react';
import { Link, useNavigate, useSearchParams } from 'react-router-dom';
import { api, liveGames } from '../api/client';
import type { Game } from '../api/catalogue';
import { draftProblems, draftToRequest, resizeDraft, SEATS_MAX, type LobbyDraft } from '../api/lobby';
import { Card, useToast } from '../components/ui';
import { useLoad } from '../lib/live';

const startDraft = (game: string | null): LobbyDraft => {
  const d = resizeDraft({ seats: [], limit: 'any', games: [], uploads: true }, 2);
  if (game) d.seats[0] = { fixed: true, game };
  return d;
};

/** The host sets up a lobby: how many seats, which are fixed to a game, and what open seats may pick. */
export function NewLobby() {
  const nav = useNavigate();
  const toast = useToast();
  const [params] = useSearchParams();
  const games = useLoad<Game[]>(() => liveGames(), []);
  const [draft, setDraft] = useState<LobbyDraft>(() => startDraft(params.get('game')));
  const [busy, setBusy] = useState(false);
  const [count, setCount] = useSeatCount(draft);
  const problems = draftProblems(draft);

  const create = () => {
    setBusy(true);
    api.lobby.create(draftToRequest(draft)).then(
      (l) => nav(`/lobby/${l.id}`),
      (e: Error) => {
        toast(e.message, 'error');
        setBusy(false);
      },
    );
  };

  return (
    <div className="lobby-new">
      <div className="page-head">
        <div>
          <h1>Start a lobby</h1>
          <p className="muted">
            Each player joins with the link, takes a seat and picks their own game. When everyone is ready, you make the room.
          </p>
        </div>
        <Link to="/create" className="btn btn-ghost">
          Make a room from files instead
        </Link>
      </div>
      <div className="create-grid">
        <div>
          <Card title="Seats">
            <label className="field field-narrow">
              <span>How many players</span>
              <input
                type="number"
                min={1}
                max={SEATS_MAX}
                value={count}
                onChange={(e) => {
                  setCount(e.target.value);
                  if (/^\d+$/.test(e.target.value) && Number(e.target.value) >= 1) setDraft((d) => resizeDraft(d, Number(e.target.value)));
                }}
                onBlur={() => setCount(String(draft.seats.length))}
              />
            </label>
            {games.error && <p className="error-text">Could not load the games: {games.error.message}</p>}
            <SeatRows draft={draft} games={games.data} onChange={setDraft} />
          </Card>
          <Card title="Open seats">
            <RulesForm draft={draft} games={games.data} onChange={setDraft} />
          </Card>
        </div>
        <Card title="Ready to start?" className="sticky">
          {problems.length > 0 ? (
            <ul className="lobby-reasons small">
              {problems.map((p) => (
                <li key={p}>{p}</li>
              ))}
            </ul>
          ) : (
            <p className="muted small">You get a link to share. You can take a seat yourself too.</p>
          )}
          <button type="button" className="btn btn-primary btn-block" disabled={busy || problems.length > 0} onClick={create}>
            Create lobby
          </button>
        </Card>
      </div>
    </div>
  );
}

/** One row per seat: open (the player picks) or fixed to a catalogue game. */
export function SeatRows({ draft, games, onChange }: { draft: LobbyDraft; games: Game[] | undefined; onChange: (d: LobbyDraft) => void }) {
  const set = (i: number, patch: Partial<LobbyDraft['seats'][number]>) =>
    onChange({ ...draft, seats: draft.seats.map((s, j) => (j === i ? { ...s, ...patch } : s)) });
  return (
    <ul className="seat-setup">
      {draft.seats.map((s, i) => (
        <li key={i}>
          <span className="slot-no">{i + 1}</span>
          <div className="seg" role="group" aria-label={`Seat ${i + 1}`}>
            <button type="button" className={s.fixed ? '' : 'on'} aria-pressed={!s.fixed} onClick={() => set(i, { fixed: false })}>
              Open (the player picks)
            </button>
            <button type="button" className={s.fixed ? 'on' : ''} aria-pressed={s.fixed} onClick={() => set(i, { fixed: true })}>
              Fixed
            </button>
          </div>
          {s.fixed && (
            <select aria-label={`Game for seat ${i + 1}`} value={s.game} onChange={(e) => set(i, { game: e.target.value })}>
              <option value="">{games ? 'Pick a game' : 'Loading games…'}</option>
              {(games ?? []).map((g) => (
                <option key={g.name} value={g.name}>
                  {g.name}
                </option>
              ))}
              {s.game && games && !games.some((g) => g.name === s.game) && <option value={s.game}>{s.game}</option>}
            </select>
          )}
        </li>
      ))}
    </ul>
  );
}

/** What players of open seats may pick. */
export function RulesForm({ draft, games, onChange }: { draft: LobbyDraft; games: Game[] | undefined; onChange: (d: LobbyDraft) => void }) {
  const toggle = (name: string, on: boolean) =>
    onChange({ ...draft, games: on ? [...draft.games, name] : draft.games.filter((g) => g !== name) });
  return (
    <div className="lobby-rules">
      <label className="check">
        <input type="radio" name="limit" checked={draft.limit === 'any'} onChange={() => onChange({ ...draft, limit: 'any' })} />
        Any game in the catalogue
      </label>
      <label className="check">
        <input type="radio" name="limit" checked={draft.limit === 'list'} onChange={() => onChange({ ...draft, limit: 'list' })} />
        Only these games
      </label>
      {draft.limit === 'list' && (
        <div className="game-checks">
          {(games ?? []).length === 0 && <p className="muted small">{games ? 'No game has a live version yet.' : 'Loading games…'}</p>}
          {(games ?? []).map((g) => (
            <label key={g.name} className="check">
              <input type="checkbox" checked={draft.games.includes(g.name)} onChange={(e) => toggle(g.name, e.target.checked)} />
              {g.name}
            </label>
          ))}
        </div>
      )}
      <label className="check">
        <input type="checkbox" checked={draft.uploads} onChange={(e) => onChange({ ...draft, uploads: e.target.checked })} />
        Players may upload their own game file
      </label>
    </div>
  );
}

/** The seat count field's text, kept in step with the draft (a half-typed number stays as typed). */
function useSeatCount(draft: LobbyDraft) {
  const [count, setCount] = useState(String(draft.seats.length));
  useEffect(() => setCount(String(draft.seats.length)), [draft.seats.length]);
  return [count, setCount] as const;
}
