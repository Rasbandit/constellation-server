-- Lobbies (issue 262): a room before it is generated, where players claim seats, pick their
-- games and options, and the host generates it.
--
-- A lobby is one document the server reads and writes whole (its seats, rules and state, as
-- JSON text), with a revision: a write names the revision it read and lands only when that is
-- still the stored one, then the revision goes up by one. Two writes over the same read leave
-- one; the other reads again and retries. The id is 128 random bits as 32 lowercase hex
-- digits, the lobby's link. Text rather than jsonb: the server never queries inside it, and
-- jsonb refuses some text a player may type.
--
-- Additive only. Rolling back to a binary without this migration:
-- DROP TABLE lobbies;
-- DELETE FROM _sqlx_migrations WHERE version = 13;
CREATE TABLE lobbies (
    id         text COLLATE "C" PRIMARY KEY CHECK (id ~ '^[0-9a-f]{32}$'),
    rev        bigint NOT NULL CHECK (rev >= 0),
    doc        text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
