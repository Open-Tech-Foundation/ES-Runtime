# Changelog for `@opentf/esrun-kysely`

All notable changes to **`@opentf/esrun-kysely`**, Kysely for ES Runtime, are
recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

This package is versioned **separately from `esrun`** and from Kysely: the
Kysely version it adapts is in the import path. See the root
[CHANGELOG.md](../../CHANGELOG.md) for the runtime itself.

## [Unreleased]

## [0.1.0] - 2026-12-22

### Added

- The `@opentf/esrun-kysely` package (DECISIONS D284, D290): `dialect()` for
  Kysely 0.29 over `runtime:db`, for PostgreSQL and CockroachDB
  (`/v0/postgres`), MySQL and MariaDB (`/v0/mysql`), and SQLite (`/v0/sqlite`).
  Queries, streaming, transactions with savepoints, cancelling, introspection
  and migrations.
