-- Published world packages (`.randopack`, design doc 19 section 6): each name's owner and its
-- versions.
--
-- A name belongs to the account that first published it. It is never freed: the owner is kept
-- as text with no reference to users, so deleting the account does not release the name. A
-- version is the manifest it published (world_manifests) and the SHA-256 of its sha256.txt,
-- which covers every entry. A name plus version is reserved forever: the server never updates
-- or deletes a row here, so a published version is immutable. seq is publish order. A
-- version is recorded before its manifest is stored (so a refused upload stores nothing), so
-- manifest has no foreign key: a version whose manifest store failed is healed by its retry.
-- Publishes of one name take turns on its world_packages row (SELECT ... FOR UPDATE).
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
    manifest   bytea NOT NULL CHECK (length(manifest) = 32),
    sums       bytea NOT NULL CHECK (length(sums) = 32),
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (name, version)
);
