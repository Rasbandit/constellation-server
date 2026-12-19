-- Lobbies (issue 262): a room before it is generated, where players claim seats, pick their
-- games and options, and the host generates it.
--
-- A lobby is one document the server reads and writes whole (its seats, rules and state, as
-- JSON text), with a revision: a write names the revision it read and lands only when that is
-- still the stored one, then the revision goes up by one. Two writes over the same read leave
-- one; the other reads again and retries. The id is the lobby's key: 10 characters of
-- lowercase base32, as a room key, the first part of its join link (the invite secret, the
-- second part, is inside the document). Text rather than jsonb: the server never queries
-- inside it, and jsonb refuses some text a player may type.
--
-- `host` (the host's account subject) and `open` let the server cap one host's open lobbies
-- and remove open ones left idle (`lobby_open_per_account_max`, `lobby_idle_expiry_secs`).
--
-- Additive only. Rolling back to a binary without this migration:
-- DROP TABLE lobbies;
-- DELETE FROM _sqlx_migrations WHERE version = 15;
CREATE TABLE lobbies (
    id         text COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z2-7]{10}$'),
    rev        bigint NOT NULL CHECK (rev >= 0),
    doc        text NOT NULL,
    host       text NOT NULL,
    open       boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX lobbies_open_by_host ON lobbies (host) WHERE open;
