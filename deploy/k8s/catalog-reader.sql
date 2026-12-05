-- Run as a PostgreSQL DBA before the first Neha schema initialization.
-- migrate-db connects with this role through NEHA_PG_CATALOG_DATABASE_URL.
-- The role has no BYPASSRLS privilege. Neha grants it SELECT only on Space
-- catalog tables and adds a permissive SELECT policy for those tables. Direct
-- runtime queries remain scoped by row-level security.

DO $$
BEGIN
    PERFORM pg_advisory_xact_lock(734_220_004);
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_migrate_reader') THEN
        CREATE ROLE neha_migrate_reader LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE;
    END IF;
    ALTER ROLE neha_migrate_reader LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE;
END
$$;

-- Set a password out of band when the DBA permits password authentication:
-- ALTER ROLE neha_migrate_reader PASSWORD '…';
