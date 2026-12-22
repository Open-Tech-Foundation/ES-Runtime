# Changelog for `@opentf/esrun-prisma`

All notable changes to **`@opentf/esrun-prisma`**, Prisma ORM for ES Runtime,
are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

This package is versioned **separately from `esrun`** and from Prisma: the
Prisma version it adapts is in the import path. See the root
[CHANGELOG.md](../../CHANGELOG.md) for the runtime itself.

## [Unreleased]

## [0.1.0] - 2026-12-22

### Added

- The `@opentf/esrun-prisma` package (DECISIONS D284, D287, D288, D289): `prismaAdapter()`
  for Prisma ORM 7 over `runtime:db`, for PostgreSQL and CockroachDB
  (`/v7/postgres`), MySQL and MariaDB (`/v7/mysql`), and SQLite (`/v7/sqlite`).
- An esdev plugin (`/v7/plugin`) that loads the generated client's query
  compiler, and keeps the bundle one file.
