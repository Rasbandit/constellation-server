-- An admin's review of a new catalogue game (issue 192). A game is listed only once an admin
-- has approved it (approved_by, the admin's account name); before that only its owners and
-- the admins see it. similar_to is the existing game whose name it looked like when it was
-- made, for that review. Games made before this migration start unapproved.
--
-- Additive only. Rolling back to a binary without this migration:
-- ALTER TABLE catalogue_games DROP COLUMN approved_by, DROP COLUMN approved_at,
--   DROP COLUMN similar_to;
-- DELETE FROM _sqlx_migrations WHERE version = 13;
ALTER TABLE catalogue_games
    ADD COLUMN approved_by text CHECK (approved_by <> ''),
    ADD COLUMN approved_at timestamptz,
    ADD COLUMN similar_to text;
