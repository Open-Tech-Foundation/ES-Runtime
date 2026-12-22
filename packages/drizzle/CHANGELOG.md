# Changelog for `@opentf/esrun-drizzle`

All notable changes to **`@opentf/esrun-drizzle`**, Drizzle ORM for ES Runtime,
are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

This package is versioned **separately from `esrun`** and from Drizzle: the
Drizzle version it adapts is in the import path. See the root
[CHANGELOG.md](../../CHANGELOG.md) for the runtime itself.

## [Unreleased]

## [0.1.0] - 2026-12-22

### Added

- The `@opentf/esrun-drizzle` package (DECISIONS D284, D288, D289): Drizzle ORM 0.45 over
  `runtime:db`, for PostgreSQL and CockroachDB (`/v0/postgres`), MySQL and MariaDB (`/v0/mysql`), and
  SQLite (`/v0/sqlite`).
  Queries, relational queries, prepared queries, and transactions with
  isolation levels and nesting.
- `migrate()` for each (`/v0/postgres/migrator`, `/v0/mysql/migrator`,
  `/v0/sqlite/migrator`), which applies the folder `drizzle-kit generate` writes and returns what it applied.
