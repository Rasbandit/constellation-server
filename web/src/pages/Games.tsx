import { useState, type FormEvent } from 'react';
import { Link, useNavigate } from 'react-router-dom';
import { api } from '../api/client';
import { searchGames, type Game } from '../api/catalogue';
import { Card, Empty, useToast } from '../components/ui';
import { useLoad } from '../lib/live';

/** The game catalogue: every game, searchable by name, and a form to add one. */
export function Games() {
  const games = useLoad<Game[]>(() => api.catalogue.list(), []);
  const [query, setQuery] = useState('');
  const shown = searchGames(games.data ?? [], query);

  return (
    <div className="games">
      <div className="page-head">
        <div>
          <h1>Games</h1>
          <p className="muted">Games you can make a room of. Each version passed the server's checks before it went live.</p>
        </div>
      </div>
      <div className="create-grid">
        <Card
          title="Catalogue"
          actions={
            <input
              type="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Search by name"
              aria-label="Search games by name"
            />
          }
        >
          {games.error && <p className="error-text">Could not load games: {games.error.message}</p>}
          <GameRows games={shown} loading={!games.data && !games.error} query={query} />
        </Card>
        <NewGame />
      </div>
    </div>
  );
}

export function GameRows({ games, loading, query }: { games: Game[]; loading: boolean; query: string }) {
  if (loading) return <Empty>Loading…</Empty>;
  if (games.length === 0) return <Empty>{query.trim() ? `No game matches “${query.trim()}”.` : 'No games yet.'}</Empty>;
  return (
    <ul className="room-list">
      {games.map((g) => (
        <li key={g.name} className="game-row">
          <div>
            <Link to={`/games/${encodeURIComponent(g.name)}`} className="room-row-title">
              {g.name}
            </Link>
            {!g.approved && <> <span className="pill version-checking">Waiting for approval</span></>}
            {g.description && <p className="muted small">{g.description}</p>}
          </div>
          <span className="muted small">by {g.created_by}</span>
        </li>
      ))}
    </ul>
  );
}

function NewGame() {
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [busy, setBusy] = useState(false);
  const toast = useToast();
  const nav = useNavigate();
  const submit = (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    api.catalogue.create(name.trim(), description.trim()).then(
      (g) => nav(`/games/${encodeURIComponent(g.name)}`),
      (err: Error) => {
        toast(err.message, 'error');
        setBusy(false);
      },
    );
  };
  return (
    <Card title="Add a game">
      <p className="muted small">
        You become its owner. Then upload its first version on its page. Once a version passes its checks, an admin approves the game
        before anyone else can see it.
      </p>
      <form onSubmit={submit}>
        <label className="field">
          Name <input value={name} onChange={(e) => setName(e.target.value)} required maxLength={100} />
        </label>
        <label className="field">
          Description <textarea value={description} onChange={(e) => setDescription(e.target.value)} rows={3} maxLength={2000} />
        </label>
        <button type="submit" className="btn btn-primary" disabled={busy || !name.trim()}>
          Add game
        </button>
      </form>
    </Card>
  );
}
