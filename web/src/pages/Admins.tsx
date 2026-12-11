import { useState, type FormEvent } from 'react';
import { accountName } from '../api/account';
import { api, HttpError, type SiteAdmins } from '../api/client';
import { Card, Empty, useToast } from '../components/ui';
import { useLoad } from '../lib/live';

/**
 * The server's admins (#270), for admins: they approve new games and manage this list. Anyone
 * else gets 403 from the server and this page says so.
 */
export function Admins() {
  const admins = useLoad<SiteAdmins>(() => api.siteAdmins.list(), []);
  if (admins.error) {
    const forbidden = admins.error instanceof HttpError && admins.error.status === 403;
    return (
      <div className="center-msg">
        <h1>{forbidden ? 'Admins only' : 'Could not load the admins'}</h1>
        <p className={forbidden ? 'muted' : 'error-text'}>{forbidden ? 'Only an admin can see this page.' : admins.error.message}</p>
      </div>
    );
  }
  if (!admins.data) return <Empty>Loading…</Empty>;
  return <AdminsView list={admins.data} onChange={admins.setData} />;
}

/** The list of admins with remove buttons, and the form to add one by username. */
export function AdminsView({ list, onChange, me = accountName() }: { list: SiteAdmins; onChange: (l: SiteAdmins) => void; me?: string | null }) {
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);
  // Removing is a click away from losing access, so the first click asks and the second does it.
  const [asking, setAsking] = useState<string | null>(null);
  const toast = useToast();
  const last = list.admins.length === 1;
  const run = (go: () => Promise<SiteAdmins>, done?: string) => {
    setBusy(true);
    go()
      .then(
        (next) => {
          onChange(next);
          if (done) toast(done);
        },
        (e: Error) => toast(e instanceof HttpError && e.status === 404 ? 'No account has that username.' : e.message, 'error'),
      )
      .finally(() => {
        setBusy(false);
        setAsking(null);
      });
  };
  const add = (e: FormEvent) => {
    e.preventDefault();
    const n = name.trim();
    run(() => api.siteAdmins.add(n), `${n} is an admin now.`);
    setName('');
  };
  return (
    <div className="admins">
      <div className="page-head">
        <div>
          <h1>Admins</h1>
          <p className="muted">Admins approve new games before others can see them, and decide who else is an admin.</p>
        </div>
      </div>
      <div className="create-grid">
        <Card title="Admins">
          <ul className="admin-list">
            {list.admins.map((a) => (
              <li key={a.name}>
                <strong>{a.name}</strong>
                {a.name === me && <span className="muted small"> (you)</span>}{' '}
                {a.server ? (
                  <span className="muted small">Set in the server's settings, so it can't be removed here.</span>
                ) : last ? (
                  <span className="muted small">The last admin stays.</span>
                ) : asking === a.name ? (
                  <span className="confirm-inline small">
                    {a.name === me ? 'Stop being an admin? You lose this page.' : `Remove ${a.name} as an admin?`}{' '}
                    <button type="button" className="btn btn-danger btn-small" disabled={busy} onClick={() => run(() => api.siteAdmins.remove(a.name))}>
                      Yes, remove
                    </button>{' '}
                    <button type="button" className="btn btn-ghost btn-small" disabled={busy} onClick={() => setAsking(null)}>
                      Keep
                    </button>
                  </span>
                ) : (
                  <button type="button" className="btn btn-ghost btn-small" disabled={busy} onClick={() => setAsking(a.name)}>
                    Remove
                  </button>
                )}
              </li>
            ))}
          </ul>
        </Card>
        <Card title="Add an admin">
          <form onSubmit={add}>
            <label className="field">
              Username <input value={name} onChange={(e) => setName(e.target.value)} autoComplete="off" required />
            </label>
            <button type="submit" className="btn btn-primary" disabled={busy || !name.trim()}>
              Make admin
            </button>
          </form>
          <p className="muted small">The account must exist already. New accounts are not admins.</p>
        </Card>
      </div>
    </div>
  );
}
