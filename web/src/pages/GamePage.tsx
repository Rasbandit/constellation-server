import { useEffect, useState, type FormEvent } from 'react';
import { Link, useParams } from 'react-router-dom';
import { api, HttpError } from '../api/client';
import { liveVersion, splitFlags, type GamePage as Page, type ReviewFlag, type GameVersion, type ScanFlag, type VersionState } from '../api/catalogue';
import type { ApWorld } from '../api/types';
import { Card, Dropzone, Empty, useToast } from '../components/ui';
import { useLoad } from '../lib/live';

/** How long to wait between looks while a version is being checked. */
const CHECKING_POLL_MS = 5000;

export const versionStateLabel: Record<VersionState, string> = {
  checking: 'Being checked',
  live: 'Live',
  failed: 'Failed its checks',
  withdrawn: 'Withdrawn',
  needs_update: 'Needs an update',
};

/** What each state means for someone making a room. */
const versionStateHelp: Record<VersionState, string> = {
  checking: 'The server is testing it. This can take several minutes.',
  live: 'Passed every check. New rooms can use it.',
  failed: 'It did not pass a check, so no room can use it.',
  withdrawn: 'Its owner took it back. Rooms already made with it keep running.',
  needs_update: 'It failed on the server’s new generator. Its owner needs to upload a version that passes.',
};

export function GamePage() {
  const { name = '' } = useParams();
  const game = useLoad<Page>(() => api.catalogue.page(name), [name]);
  const checking = game.data?.versions.some((v) => v.state === 'checking');
  useEffect(() => {
    if (!checking) return;
    const t = setInterval(game.reload, CHECKING_POLL_MS);
    return () => clearInterval(t);
  }, [checking, game.reload]);

  if (game.error) {
    const missing = game.error instanceof HttpError && game.error.status === 404;
    return (
      <div className="center-msg">
        <h1>{missing ? 'No such game' : 'Could not load the game'}</h1>
        {!missing && <p className="error-text">{game.error.message}</p>}
        <Link to="/games" className="btn">
          All games
        </Link>
      </div>
    );
  }
  if (!game.data) return <Empty>Loading…</Empty>;
  return <GameView page={game.data} onChange={game.setData} />;
}

/** The game page for `page`; `onChange` takes the page an owner's action answered with. */
export function GameView({ page, onChange }: { page: Page; onChange: (p: Page) => void }) {
  const live = liveVersion(page);
  return (
    <div className="game">
      <div className="page-head">
        <div>
          <p className="muted small">
            <Link to="/games">Games</Link> /
          </p>
          <h1>{page.name}</h1>
          {page.description && <p className="lead">{page.description}</p>}
          <p className="muted small">Owners: {page.owners.join(', ') || 'none'}</p>
        </div>
        <div className="head-actions">
          {live ? (
            <>
              <Link to={`/lobby/new?game=${encodeURIComponent(page.name)}`} className="btn">
                Start a lobby
              </Link>
              <Link to={`/create?game=${encodeURIComponent(page.name)}`} className="btn btn-primary">
                Make a room
              </Link>
            </>
          ) : (
            <span className="muted small">No version is live yet, so no room can use it.</span>
          )}
        </div>
      </div>
      {!page.approved && <Review page={page} />}
      <p className="callout" role="note">
        Each player brings their own copy of the game. This site never provides the game itself.
      </p>
      <div className="create-grid">
        <div>
          <Card title="Latest version">
            {live ? (
              <>
                <p>
                  <strong>{live.version}</strong> <StatePill state="live" />
                </p>
                {live.note ? <p className="note">{live.note}</p> : <p className="muted small">No notes for this version.</p>}
              </>
            ) : (
              <Empty>No live version yet.</Empty>
            )}
          </Card>
          <Card title="Version history">
            <VersionHistory
              versions={page.versions}
              owner={page.owner}
              details={page.owner || page.you_review}
              game={page.name}
              onChange={onChange}
              approve={page.you_review && !page.approved}
            />
          </Card>
        </div>
        {page.owner && (
          <div className="stack">
            <NewVersion game={page.name} onChange={onChange} />
            <Owners page={page} onChange={onChange} />
          </div>
        )}
      </div>
    </div>
  );
}

/**
 * A game no admin has approved yet: who can see it and what happens next. An admin also sees
 * the game it looks like, if any.
 */
export function Review({ page }: { page: Page }) {
  const live = liveVersion(page);
  return (
    <div className="callout warn" role="status">
      <p>
        <strong>Waiting for an admin to approve it.</strong> Until then only its owners and the admins can see it or make a room of it.
      </p>
      {page.you_review ? (
        live ? (
          <p className="small">Check it, then approve a live version below to list it for everyone.</p>
        ) : (
          <p className="small">It can be approved once a version passes its checks and is live.</p>
        )
      ) : (
        <p className="small">{live ? 'An admin will look at it.' : 'An admin can approve it once a version passes its checks.'}</p>
      )}
      {page.you_review && page.review_flags.length > 0 && (
        <ul className="small">
          {page.review_flags.map((f, i) => (
            <li key={i}>
              <FlagText flag={f} />
            </li>
          ))}
        </ul>
      )}
      {page.you_review && <p className="small muted">Each version's code scan findings are listed under it below.</p>}
    </div>
  );
}

/** A review flag in words; a kind this page does not know yet is shown by its name. */
function FlagText({ flag }: { flag: ReviewFlag }) {
  if (flag.kind === 'similar_name' && typeof flag.game === 'string') {
    return (
      <>
        Its name looks like <Link to={`/games/${encodeURIComponent(flag.game)}`}>{flag.game}</Link>. Make sure it is not pretending to be
        that game.
      </>
    );
  }
  return <>{`Flagged for review: ${flag.kind}`}</>;
}

export function StatePill({ state }: { state: VersionState }) {
  return <span className={`pill version-${state}`}>{versionStateLabel[state]}</span>;
}

/**
 * Every version, newest upload first, with its state. Its owners also see why one failed, what
 * the code scan warned of, and can withdraw one.
 */
export function VersionHistory({
  versions,
  owner,
  game,
  onChange,
  approve = false,
  details = owner,
}: {
  versions: GameVersion[];
  owner: boolean;
  game: string;
  onChange?: (p: Page) => void;
  /** The caller is an admin and the game waits for review: live versions get an approve button. */
  approve?: boolean;
  /** Show why a version failed and its code scan findings: owners and admins. Default: `owner`. */
  details?: boolean;
}) {
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  // Withdrawing is for good, so the first click asks and the second does it.
  const [asking, setAsking] = useState<string | null>(null);
  if (versions.length === 0) return <Empty>No versions yet.</Empty>;
  const withdraw = (v: string) => {
    setBusy(true);
    api.catalogue
      .withdraw(game, v)
      .then((p) => onChange?.(p), (e: Error) => toast(e.message, 'error'))
      .finally(() => {
        setBusy(false);
        setAsking(null);
      });
  };
  const approveVersion = (v: string) => {
    setBusy(true);
    api.catalogue
      .approve(game, v)
      .then(
        (p) => {
          onChange?.(p);
          toast(`${game} is approved and listed for everyone.`);
        },
        (e: Error) => toast(e.message, 'error'),
      )
      .finally(() => setBusy(false));
  };
  return (
    <ul className="version-list">
      {versions.map((v) => {
        const { blocking, warnings } = splitFlags(v.scan);
        return (
          <li key={v.version} className={`version-row version-row-${v.state}`}>
            <div className="version-head">
              <strong>{v.version}</strong> <StatePill state={v.state} />
              {approve && v.state === 'live' && (
                <button type="button" className="btn btn-primary btn-small" disabled={busy} onClick={() => approveVersion(v.version)}>
                  Approve and list
                </button>
              )}
              {owner && v.state !== 'withdrawn' && asking !== v.version && (
                <button type="button" className="btn btn-ghost btn-small" disabled={busy} onClick={() => setAsking(v.version)}>
                  Withdraw
                </button>
              )}
              {owner && asking === v.version && (
                <span className="confirm-inline small">
                  Withdraw for good? New rooms stop using it.{' '}
                  <button type="button" className="btn btn-danger btn-small" disabled={busy} onClick={() => withdraw(v.version)}>
                    Yes, withdraw
                  </button>{' '}
                  <button type="button" className="btn btn-ghost btn-small" disabled={busy} onClick={() => setAsking(null)}>
                    Keep it
                  </button>
                </span>
              )}
            </div>
            <p className="muted small">{versionStateHelp[v.state]}</p>
            {v.note && <p className="note">{v.note}</p>}
            {details && v.error && <p className="error-text small">Why: {v.error}</p>}
            {details && blocking.length > 0 && <Flags title="Blocked by the code scan" flags={blocking} />}
            {details && warnings.length > 0 && <Flags title="Code scan warnings (did not block it)" flags={warnings} />}
          </li>
        );
      })}
    </ul>
  );
}

function Flags({ title, flags }: { title: string; flags: ScanFlag[] }) {
  return (
    <details className="flags">
      <summary className="small">
        {title} <span className="count">{flags.length}</span>
      </summary>
      <ul className="small">
        {flags.map((f, i) => (
          <li key={i}>
            {f.file ? <code>{`${f.file}:${f.line}`}</code> : null}{' '}
            {f.reason}
          </li>
        ))}
      </ul>
    </details>
  );
}

/** An owner uploads an `.apworld` and posts it as a new version; the server then checks it. */
function NewVersion({ game, onChange }: { game: string; onChange: (p: Page) => void }) {
  const toast = useToast();
  const [file, setFile] = useState<ApWorld | null>(null);
  const [version, setVersion] = useState('');
  const [note, setNote] = useState('');
  const [busy, setBusy] = useState(false);
  const upload = (files: File[]) => {
    const f = files[0];
    if (!f) return;
    setBusy(true);
    api
      .uploadApWorld(f)
      .then(
        (w) => {
          setFile(w);
          if (!version && w.version !== 'unknown') setVersion(w.version);
        },
        (e: Error) => toast(`${f.name}: ${e.message}`, 'error'),
      )
      .finally(() => setBusy(false));
  };
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!file) return;
    setBusy(true);
    api.catalogue
      .addVersion(game, { version: version.trim(), note: note.trim(), apworld: file.id })
      .then(
        (p) => {
          onChange(p);
          setFile(null);
          setVersion('');
          setNote('');
          toast('Uploaded. The server is checking it now.');
        },
        (err: Error) => toast(err.message, 'error'),
      )
      .finally(() => setBusy(false));
  };
  return (
    <Card title="Upload a new version">
      {file ? (
        <p className="small">
          <strong>{file.fileName}</strong>{' '}
          <button type="button" className="btn btn-ghost btn-small" onClick={() => setFile(null)}>
            Change
          </button>
        </p>
      ) : (
        <Dropzone accept=".apworld" onFiles={upload} title="Drop the .apworld here" hint="or click to choose it" />
      )}
      <form onSubmit={submit}>
        <label className="field">
          Version <input value={version} onChange={(e) => setVersion(e.target.value)} required maxLength={32} placeholder="1.2.0" />
        </label>
        <label className="field">
          What changed <textarea value={note} onChange={(e) => setNote(e.target.value)} rows={3} maxLength={4000} />
        </label>
        <button type="submit" className="btn btn-primary" disabled={busy || !file || !version.trim()}>
          Post version
        </button>
      </form>
      <p className="muted small">
        The server checks it before it goes live: size, loading, a code scan and 20 test games. That takes a few minutes.
      </p>
    </Card>
  );
}

/** An owner adds or removes owners; a game keeps at least one. */
function Owners({ page, onChange }: { page: Page; onChange: (p: Page) => void }) {
  const toast = useToast();
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);
  const run = (go: () => Promise<Page>) => {
    setBusy(true);
    go()
      .then(onChange, (e: Error) => toast(e instanceof HttpError && e.status === 404 ? 'No such user.' : e.message, 'error'))
      .finally(() => setBusy(false));
  };
  return (
    <Card title="Owners">
      <p className="muted small">Owners can post and withdraw versions and add other owners.</p>
      <ul>
        {page.owners.map((o) => (
          <li key={o}>
            {o}{' '}
            {page.owners.length > 1 && (
              <button type="button" className="btn btn-ghost btn-small" disabled={busy} onClick={() => run(() => api.catalogue.removeOwner(page.name, o))}>
                Remove
              </button>
            )}
          </li>
        ))}
      </ul>
      <form
        className="inline-form"
        onSubmit={(e) => {
          e.preventDefault();
          run(() => api.catalogue.addOwner(page.name, name.trim()));
          setName('');
        }}
      >
        <label className="field grow">
          Add an owner by username <input value={name} onChange={(e) => setName(e.target.value)} autoComplete="off" required />
        </label>
        <button type="submit" className="btn" disabled={busy || !name.trim()}>
          Add
        </button>
      </form>
    </Card>
  );
}
