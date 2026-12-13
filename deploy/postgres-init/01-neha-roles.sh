#!/bin/sh
# Initializes Neha's restricted PostgreSQL roles on first database bootstrap.
#
# The container's POSTGRES_USER (default `neha_owner`) owns the database and
# runs schema setup via NEHA_PG_INIT_DATABASE_URL. Space and Host traffic runs
# as NEHA_PG_RUNTIME_ROLE (default `neha_runtime`) with NOSUPERUSER and
# NOBYPASSRLS so row-level security is enforced on every query.
# `neha_migrate_reader` is created without a password (matching
# deploy/k8s/catalog-reader.sql) so runtime credentials cannot authenticate as
# the cross-Space catalog reader.
set -eu

runtime_role="${NEHA_PG_RUNTIME_ROLE:-neha_runtime}"

case "$runtime_role" in
  ""|[0-9]*|*[!a-zA-Z0-9_]*)
    echo "NEHA_PG_RUNTIME_ROLE must be a simple SQL identifier: $runtime_role" >&2
    exit 1
    ;;
esac

psql -v ON_ERROR_STOP=1 \
  --username "$POSTGRES_USER" \
  --dbname "$POSTGRES_DB" \
  --set=runtime_role="$runtime_role" \
  --set=runtime_password="$POSTGRES_PASSWORD" <<'SQL'
REVOKE CREATE ON SCHEMA public FROM PUBLIC;

SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = :'runtime_role') AS runtime_exists \gset
\if :runtime_exists
  SELECT format(
    'ALTER ROLE %I LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS PASSWORD %L;',
    :'runtime_role', :'runtime_password'
  ) \gexec
\else
  SELECT format(
    'CREATE ROLE %I LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS PASSWORD %L;',
    :'runtime_role', :'runtime_password'
  ) \gexec
\endif

SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_migrate_reader') AS reader_exists \gset
\if :reader_exists
  ALTER ROLE neha_migrate_reader LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS;
\else
  CREATE ROLE neha_migrate_reader LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS;
\endif
SQL
