// One small app benchmarked on every runtime: shared constants.
//
// The dataset and credentials are fixed so every runtime serves the same rows
// and the load driver can assert the same values. Keep these in step with
// bench/README.md's complete-stack JSON API section.

export const PBKDF2_ITERATIONS = 10_000;
export const JWT_SECRET = new TextEncoder().encode(
  "esrun-app-bench-hs256-secret-key-2026",
);
export const JWT_TTL_SECONDS = 3600;

export const USERS = 200;
export const ITEMS = 40_000;

// Seeded users are `user1` .. `user200`, all with TEST_PASSWORD. The driver
// authenticates as user1, which owns ids 1 mod 200: 1, 201, 401, ...
export const TEST_USERNAME = "user1";
export const TEST_PASSWORD = "bench-password-1";
export const TEST_USER_ID = 1;

// Untouched seeded rows the driver can read forever.
export const STABLE_ITEM_ID = 201;
export const EXTRA_STABLE_ITEM_ID = 1;

// One mutable row per concurrent connection: user1's 128 slots, 401 + w*200.
// Kept below ITEMS (401 + 127*200 = 25,801).
export const SLOT_BASE_ID = 401;
export const SLOT_STRIDE = 200;
export const MAX_SLOTS = 128;

// Standardized connection settings for both Postgres drivers. postgres.js has
// no acquire-timeout option; bench/README.md records that asymmetry.
export const PG = {
  poolMax: 32,
  idleTimeoutMs: 30_000,
  acquireTimeoutMs: 10_000,
  connectTimeoutMs: 10_000,
  statementTimeoutMs: 10_000,
  preparedStatementCacheSize: 100,
  applicationName: "esrun-app-bench",
};
