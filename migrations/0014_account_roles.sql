-- A role on each account (issue 270): 'user' or 'admin'. Admins review new catalogue games
-- and manage who else is an admin, on the web app's Admins page. CONSTELLATION_ADMINS still
-- names admins outside the database, so a server always has a way in.
--
-- Every account, old or new, starts as a user: no migration grants admin. The role comes only
-- from CONSTELLATION_ADMINS names or from another admin on the Admins page.
--
-- Additive only. Rolling back to a binary without this migration:
-- ALTER TABLE users DROP COLUMN role;
-- DELETE FROM _sqlx_migrations WHERE version = 14;
ALTER TABLE users
    ADD COLUMN role text NOT NULL DEFAULT 'user' CHECK (role IN ('user', 'admin'));
