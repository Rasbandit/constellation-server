-- Published world packages (`.randopack`, design doc 19 section 6): each name's owner and its
-- versions.
--
-- A name belongs to the account that first published it. It is never freed: the owner is kept
-- as text with no reference to users, so deleting the account does not release the name. A
-- version is the manifest it published (world_manifests) and the SHA-256 of its sha256.txt,
-- which covers every entry. A name plus version is reserved forever: the server never updates
-- or deletes a row here, so a published version is immutable. seq is publish order. The
-- manifest is stored first (content-addressed, so a refused upload leaves at most a harmless
-- manifest any account could store through PUT /api/manifests), then the version row, so a
-- version's manifest always exists. Publishes of one name take turns on its world_packages
-- row (SELECT ... FOR UPDATE), and the name is claimed in the same transaction.
--
-- Additive only. Rolling back to a binary without this migration:
-- DROP TABLE world_package_versions, world_packages;
-- DELETE FROM _sqlx_migrations WHERE version = 12;
CREATE TABLE world_packages (
    name       text COLLATE "C" PRIMARY KEY CHECK (name <> ''),
    owner      text NOT NULL CHECK (owner <> ''),
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE world_package_versions (
    seq        bigserial PRIMARY KEY,
    name       text COLLATE "C" NOT NULL REFERENCES world_packages (name),
    version    text NOT NULL CHECK (version <> ''),
    owner      text NOT NULL,
    manifest   bytea NOT NULL REFERENCES world_manifests (id),
    sums       bytea NOT NULL CHECK (length(sums) = 32),
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (name, version)
);
