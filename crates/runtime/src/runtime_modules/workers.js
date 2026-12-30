// runtime:workers — durable workers (DECISIONS D80).
//
// A durable worker is addressable rather than spawned: you name one, and the
// runtime materializes it on demand, runs one call at a time against it, and
// keeps its state in SQLite so the next process to name it finds it where it
// was left. `Worker` — the HTML one — is a global and stays exactly that. A
// `DurableWorker` is **not** a `Worker`: it is a unit of state and single-
// threaded execution that can *run on* workers, when it is sharded.
//
//     import { DurableWorker } from "runtime:workers";
//
//     export class Counter extends DurableWorker {
//       async add(n) {
//         const total = (this.state.get("total") ?? 0) + n;
//         this.state.set("total", total);
//         return total;                       // held until that write commits
//       }
//     }
//
//     await Counter.get("hits").add(1);
//
// Three properties are the whole design, and each is a rule rather than an
// aspiration:
//
//   * **One call at a time, per worker.** Calls queue in that worker's mailbox.
//     There is no lock to take and no race to lose, which is the reason to
//     address state by worker rather than by row.
//   * **Reads are synchronous, writes are gated.** A worker's key/value state is
//     resident in its heap, so `get` is a map lookup. `set` returns a promise
//     that resolves when the write is durable, and **no call's result is
//     delivered before the writes it made have committed** — so a crash cannot
//     leave a caller believing something the disk never heard about. That gate
//     is why the writes may be coalesced at all.
//   * **The runtime owns the schema.** No DDL, no SQL, no migration script.
//
// Each phase after the first has its own decision: alarms (D81), collections
// (D82), and shards (D122) — the class's code on a `Worker` of its own while the
// storage stays here.
//
// **Capabilities.** This module adds none. It reads and writes files under its
// own directory, so it needs `--allow-read`/`--allow-write` exactly as
// `runtime:db` does, and nothing else — the durability is SQLite's and the
// authority is the filesystem's.

import { createContext } from "runtime:context";
import { connect, sqlite, sql } from "runtime:db";
import { mkdir, realPath, remove } from "runtime:fs";
import { hash } from "runtime:hashing";

const ops = __ops;

// Captured at load: these are how a value becomes bytes and back, and a program
// that later removes the globals must not silently change what its state means.
const serialize = globalThis.__structuredSerialize;
const deserialize = globalThis.__structuredDeserialize;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

const DurableErrorCode = Object.freeze({
  /// The mailbox is full: this worker has more calls waiting than `mailbox`
  /// allows. Distinct from slow — it is the queue refusing to grow, which is
  /// the only honest answer when the thing being queued for is already behind.
  Busy: "ERR_DURABLE_BUSY",
  /// Another process has this directory open. A durable directory belongs to
  /// one process at a time — two of them materializing the same worker would
  /// each believe they were the only one — and the engine enforces it with an
  /// exclusive lock on the file, which the OS releases when that process ends.
  Locked: "ERR_DURABLE_LOCKED",
  /// A value, or the whole of a worker's key/value state, is over the limit.
  /// The state is resident in memory, so the ceiling is real rather than
  /// advisory: what does not fit belongs in a database of its own.
  StateTooLarge: "ERR_DURABLE_STATE_TOO_LARGE",
  /// Stored bytes this build cannot read — written by a newer runtime whose
  /// serialization format this one does not know. Refused rather than guessed.
  StateFormat: "ERR_DURABLE_STATE_FORMAT",
  /// Two ids hashed to one file. Astronomically unlikely and checked anyway,
  /// because the alternative is two workers quietly sharing one state.
  IdCollision: "ERR_DURABLE_ID_COLLISION",
  /// The runtime is shutting down and will not start new work.
  Shutdown: "ERR_DURABLE_SHUTDOWN",
  /// The shard running this worker ended — it ran out of memory, threw where
  /// nothing was catching, or stopped answering and was terminated. The state
  /// is on disk, so the worker comes back on the next call; the call that was
  /// in flight is the one that is lost.
  ShardLost: "ERR_DURABLE_SHARD_LOST",
  /// A worker was called by a chain that already holds it — A → B → A, or a
  /// worker calling itself. Each mailbox would wait on the other for ever, so
  /// the call is refused instead, naming the chain (D130).
  Cycle: "ERR_DURABLE_CYCLE",
  /// `configure()` after the first worker was materialized. The settings decide
  /// where state lives, so changing them mid-flight would split it.
  Configured: "ERR_DURABLE_CONFIGURED",
});

class DurableError extends Error {
  constructor(message, code, options) {
    super(message, options);
    this.name = "DurableError";
    this.code = code;
  }
}

const fail = (code, message, options) => {
  throw new DurableError(message, code, options);
};

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

// Every default is a number somebody will want to change, so each is named
// rather than buried at its use site.
const defaults = {
  // Where state lives. Relative to the working directory, which is also the
  // jail (D79), so this is inside the deployment by construction.
  dir: "./.durable",
  // How long a worker may sit idle before it is closed. Eviction is checked
  // when work arrives rather than on a timer: a timer would be a reason the
  // process could never exit, and a script that used a durable worker once
  // would then hang for exactly this long.
  evictAfter: 30_000,
  // How many workers may be live — and therefore how many database handles are
  // open — at once. Past it, the least recently used are closed.
  maxLive: 128,
  // How many calls may wait on one worker before further ones are refused.
  mailbox: 1024,
  // The ceiling on one worker's key/value state, and on a single value. State
  // is resident, so these bound memory as much as they bound the file.
  stateLimit: 1024 * 1024,
  valueLimit: 128 * 1024,
  // How many times a failing `alarm()` is retried before it is given up on and
  // reported, and the longest the scheduler will sleep between looks at the
  // catalog. The ceiling matters because the machine's clock can move.
  alarmRetries: 5,
  alarmPoll: 60_000,
  // How many shards — `Worker`s of our own — the durable workers run on. Zero
  // runs them on the agent that addressed them, which is the whole story for a
  // script and for a test. `module` is where the classes are defined, and is
  // required as soon as there is a shard to tell.
  shards: 0,
  module: null,
  // What a shard is granted. It is given `imports` regardless — it finds its
  // classes by importing `module` — and nothing else unless it is named here.
  // It never needs `read` or `write` for its state: that stays on this agent.
  permissions: [],
};

let config = { ...defaults };
let started = false;

const positive = (value, name) => {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    throw new TypeError(`${name} must be a positive number`);
  }
  return value;
};

/**
 * Settings for every durable worker in this process. Optional — with no call
 * at all the defaults apply, which is the point: the first one costs no setup.
 *
 * It must come before the first worker is materialized. The settings decide
 * where state lives and how much of it is held, so changing them with workers
 * already open would split a worker's state across two answers.
 */
// `module` is imported from here and from every shard, so a relative string
// would mean a different file to each of them. Only an absolute URL means one.
function moduleUrl(value) {
  try {
    return new URL(String(value)).href;
  } catch {
    throw new TypeError(
      "configure({ module }): expected an absolute URL — " +
        'new URL("./workers.js", import.meta.url)',
    );
  }
}

function configure(options = {}) {
  if (started) {
    fail(
      DurableErrorCode.Configured,
      "configure() must be called before the first durable worker is used",
    );
  }
  if (options === null || typeof options !== "object") {
    throw new TypeError("configure(options): options must be an object");
  }
  const next = { ...config };
  for (const [key, value] of Object.entries(options)) {
    if (!(key in defaults)) {
      throw new TypeError(
        `unknown option "${key}" — expected one of: ${Object.keys(defaults).join(", ")}`,
      );
    }
    if (key === "dir") {
      // Judged here, where it was given, not at the first worker's open (F19):
      // a directory outside the jail or the write scope is an error now. A
      // `file:` URL is left to the open, which reads it as a path.
      next[key] = String(value);
      if (!/^file:/.test(next[key])) ops.fs_admits_write(next[key]);
    }
    else if (key === "module") next[key] = value === null ? null : moduleUrl(value);
    else if (key === "permissions") {
      if (!Array.isArray(value) || value.some((p) => typeof p !== "string")) {
        throw new TypeError("configure({ permissions }): expected an array of capability names");
      }
      next[key] = [...value];
    } else if (key === "shards") {
      next[key] =
        value === "auto"
          ? Math.max(1, Math.min(8, navigator.hardwareConcurrency ?? 2))
          : value === 0
            ? 0
            : positive(value, "shards");
    } else next[key] = positive(value, key);
  }
  if (next.shards > 0 && next.module === null) {
    throw new TypeError(
      "configure({ shards }) also needs { module }: a shard has to be told which module " +
        'defines the classes it runs — configure({ shards: "auto", module: new URL("./workers.js", import.meta.url) })',
    );
  }
  if (next.valueLimit > next.stateLimit) {
    throw new TypeError("valueLimit cannot exceed stateLimit");
  }
  config = next;
  return { ...config };
}

// ---------------------------------------------------------------------------
// The codec
// ---------------------------------------------------------------------------

// 1 is the structured-clone serialization the engine already performs for
// `postMessage` and `structuredClone`: it keeps Date, Map, Set, TypedArray,
// BigInt, Error and cycles, all of which JSON and MessagePack lose. The tag is
// stored beside every value so a format this build cannot read is refused by
// name instead of being handed to a deserializer that will misread it.
const CODEC_STRUCTURED_CLONE = 1;

// `limit` is the resident ceiling, and it is the *keys'* ceiling: a document
// lives in a table and is read when it is asked for, so bounding it would bound
// the thing collections exist to hold.
function encode(value, what, limit = Infinity) {
  if (typeof serialize !== "function") {
    fail(DurableErrorCode.StateFormat, "this build cannot serialize durable state");
  }
  let bytes;
  try {
    bytes = serialize(value);
  } catch (e) {
    throw new TypeError(`${what} cannot be stored — ${e?.message ?? e}`, { cause: e });
  }
  // Shared memory lives in this process only (D269); stored, it would come
  // back as a name for nothing. V8's own bytes start with 0xFF.
  if (bytes[0] !== 0xff) {
    throw new TypeError(`${what} cannot be stored — it holds a SharedArrayBuffer`);
  }
  if (bytes.byteLength > limit) {
    fail(
      DurableErrorCode.StateTooLarge,
      `${what}: ${bytes.byteLength} bytes is over the ${limit}-byte limit for one value`,
    );
  }
  return bytes;
}

function decode(bytes, codec, key) {
  if (codec !== CODEC_STRUCTURED_CLONE) {
    fail(
      DurableErrorCode.StateFormat,
      `state ${JSON.stringify(key)} was written in format ${codec}, which this build ` +
        "cannot read — it was written by a newer runtime",
    );
  }
  try {
    return deserialize(bytes);
  } catch (e) {
    fail(
      DurableErrorCode.StateFormat,
      `state ${JSON.stringify(key)} could not be read back: ${e?.message ?? e}`,
      { cause: e },
    );
  }
}

// ---------------------------------------------------------------------------
// SQLite plumbing
// ---------------------------------------------------------------------------

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// The engine's `busy_timeout` pragma is a no-op, so a second writer is told
// `ERR_DB_BUSY` immediately rather than waited for. Every write goes through
// here: exponential backoff with jitter, because two processes backing off in
// lockstep are two processes colliding again.
async function retryBusy(run, attempts = 12) {
  for (let attempt = 0; ; attempt++) {
    try {
      return await run();
    } catch (e) {
      if (e?.code !== "ERR_DB_BUSY" || attempt >= attempts) throw e;
      await sleep(Math.min(2 ** attempt, 64) * (0.5 + Math.random()));
    }
  }
}

const open = (path) => connect(`sqlite:${path}`, { driver: sqlite });

async function one(db, query, params) {
  const row = await (await db.query(query, params)).first();
  return row ? row.toObject() : null;
}

// A worker's file name is a hash of its id, not the id itself. An id is a
// string a program chose — it may hold slashes, it may be 400 characters, and
// on macOS and Windows "Cart" and "cart" are the same file. A hash is none of
// those things. The id itself is recorded in the file and in the registry, and
// checked on open, so the one-in-2^128 collision is an error rather than two
// workers quietly sharing a state.
const fileKey = (id) => hash("blake3", id, "hex").slice(0, 32);

// ---------------------------------------------------------------------------
// The registry: the catalog of what exists, and the lock on the directory
// ---------------------------------------------------------------------------

const REGISTRY_SCHEMA = [
  `CREATE TABLE IF NOT EXISTS worker (
     class       TEXT NOT NULL,
     id          TEXT NOT NULL,
     file        TEXT NOT NULL,
     created_at  INTEGER NOT NULL,
     last_active INTEGER NOT NULL,
     bytes       INTEGER NOT NULL DEFAULT 0,
     next_alarm  INTEGER,
     PRIMARY KEY (class, id)
   )`,
  // What makes an alarm findable without opening every worker's database: the
  // scheduler asks this index which one is next, and opens exactly that one.
  `CREATE INDEX IF NOT EXISTS worker_alarm ON worker (next_alarm) WHERE next_alarm IS NOT NULL`,
];

let registry = null; // { db, dir }
// The registry being opened, shared by every caller that arrives meanwhile.
let registryOpening = null;

// Every statement on the catalog goes through one queue, because a connection
// is one conversation and the catalog is the one connection that many callers
// share: twelve workers materializing at once would otherwise put twelve
// statements on it at the same time. The embedded engine does not refuse that —
// it panics from its WAL ("end_write_tx called while write lock not held"), so
// the discipline has to be here. Each worker's own database needs none of this:
// it has exactly one writer, its own flush.
//
// And whatever is waiting when the connection comes free runs as one
// transaction (D128). Each statement on its own was a commit, and a commit is a
// disk sync shared by the whole process — on a spinning disk, ~90 catalog
// writes a second for every worker there is. Grouped, a burst costs one. Every
// caller is answered when the group has committed, so nothing is acknowledged
// before it is durable. A `run` returns data, never a cursor: its answer is
// read after the transaction that produced it has ended.
let catalogDb = null;
let catalogWaiting = [];
let catalogBusy = false;

function onCatalog(run) {
  return new Promise((resolve, reject) => {
    catalogWaiting.push({ run, resolve, reject });
    if (!catalogBusy) void drainCatalog();
  });
}

async function drainCatalog() {
  catalogBusy = true;
  try {
    while (catalogWaiting.length > 0) {
      const batch = catalogWaiting;
      catalogWaiting = [];
      if (batch.length === 1 || catalogDb === null) {
        for (const item of batch) {
          try {
            item.resolve(await item.run());
          } catch (e) {
            item.reject(e);
          }
        }
        continue;
      }
      const outcomes = [];
      try {
        await catalogDb.transaction(async () => {
          for (const item of batch) {
            try {
              outcomes.push({ ok: true, value: await item.run() });
            } catch (e) {
              outcomes.push({ ok: false, error: e });
            }
          }
        });
      } catch (e) {
        // The commit failed, so nothing in the group happened — and every
        // caller hears so, including the ones whose statement ran.
        for (const item of batch) item.reject(e);
        continue;
      }
      batch.forEach((item, i) => {
        const outcome = outcomes[i];
        if (outcome.ok) item.resolve(outcome.value);
        else item.reject(outcome.error);
      });
    }
  } finally {
    catalogBusy = false;
  }
}

// Where state lives. A relative `dir` means the directory the program was
// started in (D129) — the deployment's, which is also the sandbox's root — not
// the entry file's, which is what a relative path here would otherwise resolve
// against (D25). For a bundled server the two differ: `./.durable` would sit
// inside `dist/`, and the next deploy would replace it.
async function stateDir(dir) {
  if (/^([/\\]|[A-Za-z]:[/\\]|file:)/.test(dir)) return dir;
  const root = await workingDir();
  return root === "." ? dir : `${root}/${dir.replace(/^\.\//, "")}`;
}

// The working directory as a path relative to the entry's, found without
// `cwd()` — which needs `Env`, a capability this module does not take. The
// filesystem jail knows it: its root is the working directory, and its base the
// entry's (D79). Under esdev every path is reachable (D233), so no step up is
// ever refused and a walk would climb past `/`; the jail's answer holds in both
// binaries.
async function workingDir() {
  const known = await ops.fs_working_dir();
  if (known !== null) return known;
  // A provider with no jail: each step up the sandbox allows is still inside
  // it, and the one it refuses as an escape is past its root.
  let root = ".";
  for (let depth = 0; depth < 64; depth++) {
    const up = depth === 0 ? ".." : `${root}/..`;
    try {
      await realPath(up);
    } catch (e) {
      return root;
    }
    root = up;
  }
  return root;
}

// One open per process, however many calls arrive while it is in flight. Each
// caller opening its own connection to a database that does not exist yet is
// how a new registry lost its schema: the engine shares one database per file
// only once the file exists, and a second connection that finds a database with
// no pages beside a WAL with frames discards that WAL as an orphan — the first
// connection's, still in use. It showed on macOS as a registry open failing
// with "entity not found" once the WAL had been deleted under it.
function registryDb() {
  if (registry) return Promise.resolve(registry.db);
  registryOpening ??= openRegistry().finally(() => {
    registryOpening = null;
  });
  return registryOpening;
}

async function openRegistry() {
  started = true;
  const dir = (await stateDir(config.dir)).replace(/\/+$/, "");
  await mkdir(dir, { recursive: true });
  const db = await openOwned(`${dir}/_registry.db`, dir);
  for (const ddl of REGISTRY_SCHEMA) await retryBusy(() => onCatalog(() => db.execute(ddl)));
  // A catalog written before alarms existed has no column for them. The table
  // is an index over the workers' own files rather than the state itself, so
  // widening it is the whole migration.
  const columns = await onCatalog(async () => (await db.query("PRAGMA table_info(worker)")).toArray());
  if (!columns.some((c) => c.toObject().name === "next_alarm")) {
    await retryBusy(() =>
      onCatalog(() => db.execute("ALTER TABLE worker ADD COLUMN next_alarm INTEGER")),
    );
  }
  registry = { db, dir };
  catalogDb = db;
  return db;
}

// A durable directory belongs to one process, and nothing here has to arrange
// that: the engine takes an exclusive lock on a database file for as long as it
// is open, and the OS drops it when the process ends. So the guarantee is real
// rather than advisory, and it needs no heartbeat, leaves nothing stale behind
// when a process is killed, and cannot be lost while it is held.
//
// What is missing is the sentence explaining it, since what surfaces otherwise
// is the engine's `Locking error` on a file the caller never named. There is no
// distinct code to match on — the classification does not reach that far — so
// the message is matched, deliberately and narrowly: an unrecognized failure is
// re-thrown untouched rather than blamed on a lock.
async function openOwned(path, dir) {
  try {
    return await open(path);
  } catch (e) {
    if (!/lock/i.test(e?.message ?? "")) throw e;
    fail(
      DurableErrorCode.Locked,
      `another process has the durable workers in ${dir} open — a directory belongs ` +
        "to one process at a time, and this one is refused until that process exits",
      { cause: e },
    );
  }
}

// ---------------------------------------------------------------------------
// A worker's state
// ---------------------------------------------------------------------------

const UPSERT_ONE = `INSERT INTO _state (key, value, codec) VALUES (?, ?, ?)
   ON CONFLICT(key) DO UPDATE SET value = excluded.value, codec = excluded.codec`;

const WORKER_SCHEMA = [
  `CREATE TABLE IF NOT EXISTS _state (
     key   TEXT PRIMARY KEY,
     value BLOB NOT NULL,
     codec INTEGER NOT NULL
   )`,
  `CREATE TABLE IF NOT EXISTS _meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)`,
];

// A time may be given as a Date or as milliseconds since the epoch — the two
// spellings every other timer in this runtime accepts.
function whenMs(when) {
  const at = when instanceof Date ? when.getTime() : when;
  if (typeof at !== "number" || !Number.isFinite(at)) {
    throw new TypeError("an alarm time must be a Date or a number of milliseconds");
  }
  return Math.trunc(at);
}

// Whether two byte strings are the same. Short-circuits on length, which is
// what almost every different value differs in.
function same(a, b) {
  if (a === undefined || a.byteLength !== b.byteLength) return false;
  for (let i = 0; i < a.byteLength; i++) if (a[i] !== b[i]) return false;
  return true;
}

// One at a time, in the order they were asked for.
function serial(chain, work) {
  const next = chain.tail.then(() => work());
  chain.tail = next.then(
    () => {},
    () => {},
  );
  return next;
}

// Marks `promise` as having a rejection handler, and returns it unchanged. The
// rejection still reaches anyone who awaits it.
function handled(promise) {
  promise.catch(() => {});
  return promise;
}

/**
 * The key/value state of one durable worker: resident in this process, written
 * behind the call that changed it, and never handed to a caller before it is on
 * disk (see the gate in `LiveWorker.call`).
 */
const NESTED_TRANSACTION =
  "state.transaction() inside an open transaction: the open one already covers this work — run it directly";

class State {
  #db;
  #values = new Map(); // key -> { value, bytes }
  #dirty = new Set();
  #flushing = null;
  #queued = null;
  #bytes = 0;
  #closed = false;
  #alarm = null; // ms, or null
  #index; // (at, early) => Promise — keeps the catalog's copy in step
  #handler = null; // whether the class has an alarm() method; null until known
  #collections; // declared name -> { index, unique }
  #opened = new Map(); // name -> Collection
  // A sharded worker's values live in the shard that runs it. What the host
  // keeps is the bytes — which is all a flush, a size and a comparison need —
  // so nothing is decoded here twice.
  #remote = false;

  #attempt = 0;
  // Whether `alarm()` set or deleted the alarm itself since the scheduler
  // suspended it — which decides what the scheduler does with it afterwards.
  #alarmTouched = false;
  #chain = { tail: Promise.resolve() };
  #txChain = { tail: Promise.resolve() };
  #tx = false;
  #txWrites = []; // the writes the open transaction has started, awaited or not
  // While a transaction is open: each key it changed, mapped to what the cache
  // held before (`undefined` for absent), so a rollback can put the cache back
  // as the database will be (F29).
  #undo = null;

  constructor(db, { rows, alarm, attempt, index, collections, remote = false }) {
    this.#db = db;
    this.#collections = collections;
    this.#remote = remote;
    this.#alarm = alarm;
    this.#attempt = attempt;
    this.#index = index;
    /**
     * When this worker's `alarm()` should next run.
     *
     * The time is stored beside the state, so it survives a restart the same
     * way the state does — and a worker with an alarm set is woken by the
     * scheduler whether or not anybody addresses it.
     */
    this.alarm = Object.freeze({
      /** The time set, or `null`. Synchronous, like the rest of the state. */
      get: () => this.#alarm && new Date(this.#alarm),
      /** Sets it; resolves when it is durable. A time in the past runs at once. */
      set: (when) => this.#setAlarm(when),
      /** Unsets it. */
      delete: () => this.#setAlarm(null),
    });
    for (const row of rows) {
      const { key, value, codec } = row;
      this.#values.set(key, {
        value: remote ? undefined : decode(value, codec, key),
        bytes: value.byteLength,
        encoded: value,
      });
      this.#bytes += value.byteLength;
    }
  }

  #open() {
    if (this.#closed) {
      fail(DurableErrorCode.Shutdown, "this durable worker has been evicted");
    }
  }

  #key(key) {
    if (typeof key !== "string") throw new TypeError("a state key must be a string");
    if (key.length === 0) throw new TypeError("a state key must not be empty");
    return key;
  }

  /** The value stored under `key`, or `undefined`. Synchronous: the state is
   * already here. Mutating what comes back changes nothing on disk — a value is
   * stored by `set`, not by being touched. */
  get(key) {
    this.#open();
    const held = this.#values.get(this.#key(key));
    if (held === undefined) return undefined;
    if (held.value === undefined && this.#remote && held.encoded !== undefined) {
      held.value = decode(held.encoded, CODEC_STRUCTURED_CLONE, key);
    }
    return held.value;
  }

  has(key) {
    this.#open();
    return this.#values.has(this.#key(key));
  }

  /** Stores `value`, and resolves once it is durable. The value is visible to
   * `get` immediately; the promise is what "written down" means. */
  set(key, value) {
    this.#open();
    this.#write(this.#key(key), value);
    return this.#schedule();
  }

  /** Several keys in one commit — which is also one transaction and one
   * crossing, so a batch costs about what a single write costs. */
  setMany(entries) {
    this.#open();
    const pairs = entries instanceof Map ? [...entries] : Object.entries(entries ?? {});
    for (const [key, value] of pairs) this.#write(this.#key(key), value);
    return this.#schedule();
  }

  delete(key) {
    this.#open();
    const k = this.#key(key);
    const held = this.#values.get(k);
    this.#journal(k);
    if (held) this.#bytes -= held.bytes;
    this.#values.delete(k);
    this.#dirty.add(k);
    return this.#schedule();
  }

  deleteMany(keys) {
    this.#open();
    for (const key of keys) {
      const k = this.#key(key);
      const held = this.#values.get(k);
      this.#journal(k);
      if (held) this.#bytes -= held.bytes;
      this.#values.delete(k);
      this.#dirty.add(k);
    }
    return this.#schedule();
  }

  clear() {
    this.#open();
    return this.deleteMany([...this.#values.keys()]);
  }

  getMany(keys) {
    this.#open();
    const out = new Map();
    for (const key of keys) out.set(key, this.#values.get(this.#key(key))?.value);
    return out;
  }

  /** The keys, in sorted order, optionally narrowed. Synchronous, for the same
   * reason `get` is. */
  keys(options = {}) {
    this.#open();
    const { prefix, start, end, limit, reverse = false } = options;
    let keys = [...this.#values.keys()].sort();
    if (prefix !== undefined) keys = keys.filter((k) => k.startsWith(prefix));
    if (start !== undefined) keys = keys.filter((k) => k >= start);
    if (end !== undefined) keys = keys.filter((k) => k < end);
    if (reverse) keys.reverse();
    if (limit !== undefined) keys = keys.slice(0, positive(limit, "limit"));
    return keys;
  }

  /** `[key, value]` pairs, narrowed the same way `keys` is. */
  list(options = {}) {
    return this.keys(options).map((key) => [key, this.#values.get(key).value]);
  }

  /**
   * Keys written by the shard this worker runs on. They arrive encoded — the
   * shard did that, and checked them against the same ceilings — so this is the
   * same write path with the encoding already done.
   */
  writeRemote(puts, dels) {
    this.#open();
    for (const [key, bytes] of puts) {
      const held = this.#values.get(key);
      this.#journal(key);
      this.#bytes = this.#bytes - (held?.bytes ?? 0) + bytes.byteLength;
      this.#values.set(key, { value: undefined, bytes: bytes.byteLength, encoded: bytes });
      this.#dirty.add(key);
    }
    for (const key of dels) {
      const held = this.#values.get(key);
      this.#journal(key);
      if (held) this.#bytes -= held.bytes;
      this.#values.delete(key);
      this.#dirty.add(key);
    }
    return this.#schedule();
  }

  /**
   * A transaction a shard opened. The host holds it open while the shard runs
   * the callback — every message that arrives meanwhile joins it — and the
   * shard says how it ended.
   */
  remoteTransaction() {
    let control;
    let ready;
    const started = new Promise((resolve) => {
      ready = resolve;
    });
    const done = this.transaction(
      () =>
        new Promise((resolve, reject) => {
          control = { finish: resolve, fail: reject };
          ready();
        }),
    );
    handled(done);
    // Raced with `done`, so a transaction that fails before its body starts is
    // reported rather than waited on for ever.
    return Promise.race([started, done]).then(() => ({ ...control, done }));
  }

  /** The stored page as it is on disk: what a shard is handed when it opens. */
  *encodedEntries() {
    for (const [key, held] of this.#values) yield [key, held.encoded];
  }

  /** How many keys are stored. */
  get size() {
    return this.#values.size;
  }

  /** How many bytes they take, which is what the limit is measured against. */
  get bytes() {
    return this.#bytes;
  }

  /** Waits for every write made so far to be durable. The gate does this for a
   * call's result; call it yourself before a side effect that leaves the
   * process — a `fetch`, a message — since only the result is gated. */
  async sync() {
    if (this.#tx) {
      // Waiting for the transaction from inside it would be waiting for
      // ourselves; writing into it is what "make it durable" means here, and it
      // becomes true at the commit.
      await this.#flushWithin();
      return;
    }
    while (this.#flushing || this.#dirty.size > 0) {
      await (this.#flushing ?? this.#schedule());
    }
  }

  /**
   * Resolves when every write made before now is on disk — and, unlike
   * `sync()`, not the writes made while it waits. It is what the gate waits
   * for (D128): with the next call already running and writing, "no write
   * outstanding" may never come, but the flush that carries this call's writes
   * always does. Flushes are ordered, so it also carries every earlier one.
   */
  committed() {
    if (this.#tx) return this.sync();
    if (this.#dirty.size > 0) return this.#schedule();
    return this.#flushing ?? Promise.resolve();
  }

  /**
   * Runs `work` with this worker's database to itself.
   *
   * A connection is one conversation — the catalog learned that the hard way —
   * and a worker has two callers for its own: the flush behind a `set`, and
   * whatever a collection is doing. They are not ordered by anything else, so
   * they are ordered here. Re-entrant, because a collection call inside a
   * `transaction` is already holding it.
   */
  run(work) {
    // Two chains, and which one a statement joins depends on whether a
    // transaction is open. Outside one, *nothing* bypasses: a flush and a
    // collection write both want this connection and neither knows about the
    // other, which is exactly the pair that put two statements on it and
    // panicked the engine. Inside one, the outer queue is already held by the
    // transaction, so joining it again would be a wait on itself — the inner
    // chain keeps that work one-at-a-time without waiting for the holder.
    return serial(this.#tx ? this.#txChain : this.#chain, work);
  }

  /**
   * A named collection: rows in a table of their own, queried rather than held.
   *
   * Only what the class declared in `static schema` exists — a name it does not
   * know is a typo, and a typo that quietly made a table would be a second
   * store nobody meant to have.
   */
  collection(name) {
    this.#open();
    const declared = this.#collections.get(name);
    if (declared === undefined) {
      const known = [...this.#collections.keys()];
      throw new TypeError(
        `no collection ${JSON.stringify(name)} is declared on this durable worker` +
          (known.length ? ` — it has ${known.map((n) => JSON.stringify(n)).join(", ")}` : ""),
      );
    }
    let held = this.#opened.get(name);
    if (held === undefined) {
      held = new Collection(this, this.#db, name, declared);
      this.#opened.set(name, held);
    }
    return held;
  }

  /**
   * Runs `work` inside a transaction over everything this worker stores — its
   * keys and its collections alike. It commits when `work` returns and rolls
   * back when it throws.
   */
  transaction(work) {
    this.#open();
    // A worker runs one call at a time, so a transaction already open is this
    // call's own: a nested one, or two started together. Either waited on
    // itself for ever (F30). The open one already covers the work.
    if (this.#tx) return Promise.reject(new TypeError(NESTED_TRANSACTION));
    return this.run(async () => {
      this.#tx = true;
      this.#txWrites = [];
      this.#undo = new Map();
      const bytes = this.#bytes;
      const dirty = new Set(this.#dirty);
      let committed = false;
      try {
        const result = await this.#db.transaction(async () => {
          let value;
          try {
            value = await work();
          } catch (e) {
            // The writes `work` started without awaiting are still statements
            // on this connection; a ROLLBACK under them panicked the engine.
            // They are let finish, then undone with the rest.
            await Promise.allSettled(this.#txWrites);
            throw e;
          }
          // Anything `set` left behind goes in before the commit, so a
          // transaction really does cover both halves of this worker's storage.
          await this.#flushWithin();
          // And so does every write `work` started without awaiting it. Those
          // are statements still queued on this connection: committing past
          // them would run them after the COMMIT — outside the transaction,
          // and after the gate had let the call's result go. One that failed
          // rolls the whole transaction back, as an awaited one would have.
          await Promise.all(this.#txWrites);
          return value;
        });
        committed = true;
        return result;
      } finally {
        if (!committed) {
          // Rolled back: the cache goes back to what the database now holds.
          // The keys dirty at the start were written into the transaction and
          // rolled back with it, so they are dirty again.
          for (const [key, held] of this.#undo) {
            if (held === undefined) this.#values.delete(key);
            else this.#values.set(key, held);
          }
          this.#bytes = bytes;
          this.#dirty = dirty;
        }
        this.#tx = false;
        this.#txWrites = [];
        this.#undo = null;
      }
    });
  }

  // The dirty keys, written on the connection the transaction is already
  // holding. Not a flush: no queue and no scheduling. The transaction keeps the
  // promise, so it cannot commit before the write has happened.
  #flushWithin() {
    const keys = [...this.#dirty];
    this.#dirty.clear();
    if (keys.length === 0) return Promise.resolve();
    const { puts, gone } = this.#pending(keys);
    const written = handled(retryBusy(() => this.run(() => this.#commit(puts, gone))));
    this.#txWrites.push(written);
    return written;
  }

  // The catalog is written *before* the worker's own file and again after, and
  // that order is the whole reliability argument: the catalog is only an index,
  // so an entry that is early causes a wake-up that finds nothing to do — while
  // one that is late is an alarm that never fires. Between the two writes a
  // crash therefore leaves the index early, never late. (`MIN` on the way in,
  // exact on the way out, so moving an alarm *later* still cannot lose the one
  // it replaced.)
  async #setAlarm(when) {
    this.#open();
    if (when !== null && this.#handler === false) {
      throw new TypeError(
        "this durable worker has no alarm() method, so an alarm set on it could never run",
      );
    }
    this.#alarmTouched = true;
    const at = when === null ? null : whenMs(when);
    if (at !== null) await this.#index(at, true);
    await retryBusy(() =>
      this.run(() =>
        at === null
          ? this.#db.execute("DELETE FROM _meta WHERE key = 'alarm'")
          : this.#db.execute(
              sql`INSERT INTO _meta (key, value) VALUES ('alarm', ${String(at)})
                  ON CONFLICT(key) DO UPDATE SET value = excluded.value`,
            ),
      ),
    );
    this.#alarm = at;
    await this.#index(at, false);
  }

  /**
   * For the scheduler, before it runs `alarm()`: the alarm reads as cleared
   * while its handler runs — so setting the next time is how a handler repeats —
   * but it stays on disk and in the catalog until the scheduler settles it
   * afterwards. A process that dies mid-handler therefore runs it again after a
   * restart, rather than losing it (D81, amended): at least once, not at most.
   */
  suspendAlarm() {
    this.#alarm = null;
    this.#alarmTouched = false;
  }

  /** Whether the handler set or deleted the alarm itself since `suspendAlarm`. */
  get alarmTouched() {
    return this.#alarmTouched;
  }

  /** Told once, when the instance exists: whether its class can answer an
   * alarm at all. Setting one on a class that cannot is refused at the `set`,
   * where the mistake is, rather than by a scheduler nobody is watching. */
  set alarmHandler(present) {
    this.#handler = present;
  }

  /** How many times the pending alarm has failed. Stored, so a retry count is
   * not lost with the process that was counting. */
  get alarmAttempt() {
    return this.#attempt;
  }

  async setAlarmAttempt(n) {
    this.#attempt = n;
    await retryBusy(() =>
      this.run(() =>
        n === 0
          ? this.#db.execute("DELETE FROM _meta WHERE key = 'alarm_attempt'")
          : this.#db.execute(
              sql`INSERT INTO _meta (key, value) VALUES ('alarm_attempt', ${String(n)})
                  ON CONFLICT(key) DO UPDATE SET value = excluded.value`,
            ),
      ),
    );
  }

  // Notes `key`'s cached entry the first time an open transaction changes it.
  #journal(key) {
    if (this.#undo !== null && !this.#undo.has(key)) this.#undo.set(key, this.#values.get(key));
  }

  #write(key, value) {
    const bytes = encode(value, `state.set(${JSON.stringify(key)})`, config.valueLimit);
    const held = this.#values.get(key);
    // A `set` that stores what is already stored is not a write. It is worth
    // checking because the storing is the expensive half: a commit that changes
    // a page costs several milliseconds against one that changes none, and
    // "read it, put it back" is what a handler written against a resident state
    // does all day. The comparison is over the encoded bytes, so it is exact
    // rather than a guess about object identity.
    if (held && same(held.encoded, bytes)) {
      held.value = value;
      return;
    }
    const next = this.#bytes - (held?.bytes ?? 0) + bytes.byteLength;
    if (next > config.stateLimit) {
      fail(
        DurableErrorCode.StateTooLarge,
        `this worker's state would be ${next} bytes, over the ${config.stateLimit}-byte ` +
          "limit — state this size belongs in a database of its own",
      );
    }
    this.#journal(key);
    this.#bytes = next;
    this.#values.set(key, { value, bytes: bytes.byteLength, encoded: bytes });
    this.#dirty.add(key);
  }

  // One flush is in flight at a time. Writes that arrive while it runs are
  // committed by the next one, and every caller waiting on this generation is
  // resolved by the commit that carried it.
  //
  // `handled` is not decoration. `set()` returns this promise and is routinely
  // *not* awaited — the gate at the end of the call is what a program relies on
  // — so a failed commit would otherwise be an unhandled rejection, which in
  // this runtime ends the process. Attaching a handler here marks the promise
  // handled without consuming it: a caller that does await `set()` still sees
  // the failure, and so does the gate.
  #schedule() {
    // Inside a transaction there is no flush to schedule: the write goes into
    // the transaction with everything else, and becomes true when it commits —
    // which is what a statement inside a transaction has always meant.
    if (this.#tx) return this.#flushWithin();
    if (this.#queued) return this.#queued;
    if (this.#flushing) {
      // The next flush, behind the one in flight. When it starts it *becomes*
      // the one in flight, so `#flushing` is never null while a commit is
      // running — which is what `sync()` and the gate look at. It was: a queued
      // flush ran with `#flushing` already cleared by the one before it, and a
      // gate that saw nothing dirty and nothing in flight let a result go
      // before its write had landed.
      const next = () => {
        this.#flushing = this.#queued;
        this.#queued = null;
        return this.#flush();
      };
      this.#queued = handled(this.#flushing.then(next, next));
      return this.#queued;
    }
    this.#flushing = handled(Promise.resolve().then(() => this.#flush()));
    return this.#flushing;
  }

  // Runs as `#flushing`, which stays set until this flush ends — and, when a
  // flush is queued behind it, until that one has taken over.
  async #flush() {
    const keys = [...this.#dirty];
    this.#dirty.clear();
    try {
      if (keys.length === 0 || this.#closed) return;
      const { puts, gone } = this.#pending(keys);
      try {
        await retryBusy(() => this.run(() => this.#commit(puts, gone)));
      } catch (e) {
        // The keys go back on the dirty set: a failed commit must not be a
        // write that quietly never happens, and the next flush retries it.
        for (const key of keys) this.#dirty.add(key);
        throw e;
      }
    } finally {
      if (this.#queued === null) this.#flushing = null;
    }
    if (this.#dirty.size > 0) this.#schedule();
  }

  #pending(keys) {
    const puts = [];
    const gone = [];
    for (const key of keys) {
      const held = this.#values.get(key);
      if (held) puts.push([key, held.encoded, CODEC_STRUCTURED_CLONE]);
      else gone.push([key]);
    }
    return { puts, gone };
  }

  // One changed key is what a call usually leaves behind, and a statement on
  // its own is already atomic — so the common case is one op crossing and one
  // implicit transaction rather than a BEGIN, a statement and a COMMIT, which
  // is three.
  #commit(puts, gone) {
    if (gone.length === 0 && puts.length === 1) {
      return this.#db.execute(UPSERT_ONE, puts[0]);
    }
    if (puts.length === 0 && gone.length === 1) {
      return this.#db.execute("DELETE FROM _state WHERE key = ?", gone[0]);
    }
    return this.#db.transaction(async (tx) => {
      if (puts.length > 0) await tx.executeMany(UPSERT_ONE, puts);
      if (gone.length > 0) await tx.executeMany("DELETE FROM _state WHERE key = ?", gone);
    });
  }

  async close() {
    await this.sync();
    this.#closed = true;
  }
}


// ---------------------------------------------------------------------------
// Collections
// ---------------------------------------------------------------------------

// A collection is a table of its own: the document as bytes, and the fields the
// class declared as real columns beside it, indexed. Which is the whole trade —
// what is declared can be queried and sorted by the database, and what is not is
// inside a blob the database cannot see into, because the blob is what keeps a
// `Date` a `Date`.
const NAME = /^[A-Za-z0-9_]{1,64}$/;

const table = (name) => `"c_${name}"`;
const column = (field) => `"f_${field}"`;

// Parses `static schema` into what the storage layer needs, and refuses
// anything it could not build a table from — at the first use of the class,
// which is where a schema typo should be reported.
const parsed = new WeakMap();

// Parsed once per class, and parsed at `get()` rather than at the first open:
// a schema is a literal in the source, so a typo in one should be reported by
// the line that addresses the worker, not by the filesystem later.
function schemaOf(cls) {
  let held = parsed.get(cls);
  if (held === undefined) {
    held = parseSchema(cls);
    parsed.set(cls, held);
  }
  return held;
}

function parseSchema(cls) {
  const schema = cls.schema;
  const out = new Map();
  if (schema === undefined) return out;
  if (schema === null || typeof schema !== "object") {
    throw new TypeError(`${storageName(cls)}: static schema must be an object`);
  }
  const { collections = {}, ...rest } = schema;
  const unknown = Object.keys(rest);
  if (unknown.length > 0) {
    throw new TypeError(
      `${storageName(cls)}: static schema has no ${JSON.stringify(unknown[0])} — it takes { collections }`,
    );
  }
  for (const [name, declared] of Object.entries(collections)) {
    if (!NAME.test(name)) {
      throw new TypeError(`${storageName(cls)}: ${JSON.stringify(name)} is not a collection name`);
    }
    const { index = [], unique = [], ...extra } = declared ?? {};
    const left = Object.keys(extra);
    if (left.length > 0) {
      throw new TypeError(
        `${storageName(cls)}.${name}: no such option ${JSON.stringify(left[0])} — it takes { index, unique }`,
      );
    }
    const fields = new Map();
    for (const [list, isUnique] of [
      [index, false],
      [unique, true],
    ]) {
      if (!Array.isArray(list)) {
        throw new TypeError(`${storageName(cls)}.${name}: index and unique must be arrays`);
      }
      for (const field of list) {
        if (typeof field !== "string" || !NAME.test(field)) {
          throw new TypeError(
            `${storageName(cls)}.${name}: ${JSON.stringify(field)} is not a field name — ` +
              "a declared field is a plain top-level property",
          );
        }
        if (field === "id" || field === "doc" || field === "codec") {
          throw new TypeError(
            `${storageName(cls)}.${name}: ${JSON.stringify(field)} is a column this table already has`,
          );
        }
        fields.set(field, isUnique || (fields.get(field) ?? false));
      }
    }
    out.set(name, fields);
  }
  return out;
}

// What a declared field may be, and what it becomes in its column. A column
// exists to be compared and sorted, so what goes in it has to be a value SQLite
// can order — and a document that would put something else there is a mistake
// worth reporting at the insert rather than at the query.
function promoted(value, field) {
  if (value === undefined || value === null) return null;
  if (typeof value === "string" || typeof value === "number") return value;
  if (typeof value === "boolean") return value ? 1 : 0;
  if (value instanceof Date) return value.getTime();
  if (typeof value === "bigint") return Number(value);
  throw new TypeError(
    `the declared field ${JSON.stringify(field)} must be a string, number, boolean, Date or null — ` +
      `got ${value?.constructor?.name ?? typeof value}`,
  );
}

// The operators a `where` may use. Everything else is a bare value, which is
// equality — the case almost every query is.
const OPERATORS = {
  eq: "=",
  ne: "!=",
  gt: ">",
  gte: ">=",
  lt: "<",
  lte: "<=",
};

// What the declared schema hashes to. Compared against the hash stored in the
// worker's own file, so an unchanged schema costs a string comparison and a
// changed one costs the difference — the reason a wake-up is not a migration.
const schemaHash = (collections) =>
  hash(
    "blake3",
    JSON.stringify([...collections].map(([name, fields]) => [name, [...fields].sort()])),
    "hex",
  );

// Brings one worker's file up to what its class declares: the tables, the
// columns for declared fields, and the indexes over them. It runs at hydration,
// which is what makes a deploy's first wake the slow one — the alternative is a
// migration step somebody has to remember to run against every worker.
//
// Nothing is ever dropped. A field or a collection removed from the schema
// leaves its column and its table alone: the class stopped asking for it, which
// is not the same as the data being unwanted, and a schema edit that deletes
// rows is a schema edit nobody can undo.
async function ensureCollections(store, collections, stored) {
  const want = schemaHash(collections);
  if (stored === want) return want;
  for (const [name, fields] of collections) {
    await retryBusy(() =>
      store.execute(
        `CREATE TABLE IF NOT EXISTS ${table(name)} (
           id    TEXT PRIMARY KEY,
           doc   BLOB NOT NULL,
           codec INTEGER NOT NULL
         )`,
      ),
    );
    const info = await (await store.query(`PRAGMA table_info(${table(name)})`)).toArray();
    const have = new Set(info.map((c) => c.toObject().name));
    const added = [];
    for (const field of fields.keys()) {
      if (have.has(`f_${field}`)) continue;
      await retryBusy(() =>
        store.execute(`ALTER TABLE ${table(name)} ADD COLUMN ${column(field)}`),
      );
      added.push(field);
    }
    // A column added to a table that already has rows is null in all of them,
    // and a query over it would then quietly miss every document written before
    // the field was declared. So the documents are read once and the column
    // filled in — the cost of declaring a field late, paid where it is visible.
    if (added.length > 0) {
      const rows = await (await store.query(`SELECT id, doc, codec FROM ${table(name)}`)).toArray();
      const updates = rows.map((row) => {
        const r = row.toObject();
        const doc = decode(r.doc, r.codec, name);
        return [...added.map((field) => promoted(doc?.[field], field)), r.id];
      });
      if (updates.length > 0) {
        await retryBusy(() =>
          store.executeMany(
            `UPDATE ${table(name)} SET ${added.map((f) => `${column(f)} = ?`).join(", ")} WHERE id = ?`,
            updates,
          ),
        );
      }
    }
    for (const [field, unique] of fields) {
      await retryBusy(() =>
        store.execute(
          `CREATE ${unique ? "UNIQUE " : ""}INDEX IF NOT EXISTS "c_${name}_f_${field}" ` +
            `ON ${table(name)} (${column(field)})`,
        ),
      );
    }
  }
  await retryBusy(() =>
    store.execute(
      sql`INSERT INTO _meta (key, value) VALUES ('schema', ${want})
          ON CONFLICT(key) DO UPDATE SET value = excluded.value`,
    ),
  );
  return want;
}

class Collection {
  #state;
  #db;
  #name;
  #fields;

  constructor(state, db, name, fields) {
    this.#state = state;
    this.#db = db;
    this.#name = name;
    this.#fields = fields;
  }

  /** The collection's name, as the class declared it. */
  get name() {
    return this.#name;
  }

  /**
   * Stores `doc`, returning its id — `doc.id` when it has one, a fresh UUID
   * when it does not. An id that is already there is replaced.
   */
  async insert(doc) {
    const [row] = this.#rows([doc]);
    await retryBusy(() => this.#state.run(() => this.#db.execute(this.#upsert(), row)));
    return row[0];
  }

  /** Several documents in one statement, which is one crossing and one commit. */
  async insertMany(docs) {
    const rows = this.#rows(docs);
    if (rows.length === 0) return [];
    await retryBusy(() => this.#state.run(() => this.#db.executeMany(this.#upsert(), rows)));
    return rows.map((row) => row[0]);
  }

  /** The document with `id`, or `undefined`. */
  async get(id) {
    const row = await this.#state.run(() =>
      one(this.#db, `SELECT doc, codec FROM ${table(this.#name)} WHERE id = ?`, [text(id)]),
    );
    return row === null ? undefined : decode(row.doc, row.codec, `${this.#name}/${id}`);
  }

  /**
   * Applies `patch` — an object to merge, or a function of the document — and
   * returns what is now stored, or `undefined` if there was nothing to change.
   */
  async update(id, patch) {
    const current = await this.get(id);
    if (current === undefined) return undefined;
    const next = typeof patch === "function" ? await patch(current) : { ...current, ...patch };
    if (next === undefined || next === null) return undefined;
    next.id = current.id ?? text(id);
    const [row] = this.#rows([next]);
    await retryBusy(() => this.#state.run(() => this.#db.execute(this.#upsert(), row)));
    return next;
  }

  /** Removes it. Resolves to whether there was one. */
  async delete(id) {
    const result = await retryBusy(() =>
      this.#state.run(() =>
        this.#db.execute(`DELETE FROM ${table(this.#name)} WHERE id = ?`, [text(id)]),
      ),
    );
    return result.changes > 0;
  }

  /** Removes everything `where` selects, and answers how many that was. */
  async deleteWhere(where) {
    const { text: clause, params } = this.#where(where);
    const result = await retryBusy(() =>
      this.#state.run(() =>
        this.#db.execute(`DELETE FROM ${table(this.#name)}${clause}`, params),
      ),
    );
    return result.changes;
  }

  /**
   * A query. Nothing runs until it is iterated, `toArray`-ed, or counted.
   *
   *     await state.collection("messages")
   *       .find({ authorId: "u1", ts: { gte: since } })
   *       .sort({ ts: "desc" })
   *       .limit(20)
   *       .toArray();
   *
   * Every field named has to be one the class declared, because the rest are
   * inside a blob the database cannot see into. `{ scan: true }` says to read
   * the documents and filter them here instead, which is honest work on a small
   * collection and a full read on a large one.
   */
  find(where = {}, options = {}) {
    return new Query(this.#state, this.#db, this.#name, this.#fields, where, options);
  }

  /** How many documents `where` selects. */
  count(where = {}, options = {}) {
    return this.find(where, options).count();
  }

  #upsert() {
    const fields = [...this.#fields.keys()];
    const columns = ["id", "doc", "codec", ...fields.map(column)];
    return (
      `INSERT INTO ${table(this.#name)} (${columns.join(", ")}) ` +
      `VALUES (${columns.map(() => "?").join(", ")}) ` +
      `ON CONFLICT(id) DO UPDATE SET ${columns
        .slice(1)
        .map((c) => `${c} = excluded.${c}`)
        .join(", ")}`
    );
  }

  #rows(docs) {
    return [...docs].map((doc) => {
      if (doc === null || typeof doc !== "object") {
        throw new TypeError("a document must be an object");
      }
      const id = typeof doc.id === "string" && doc.id.length > 0 ? doc.id : crypto.randomUUID();
      const stored = doc.id === id ? doc : { ...doc, id };
      const bytes = encode(stored, `the document ${JSON.stringify(id)} in ${this.#name}`);
      return [
        id,
        bytes,
        CODEC_STRUCTURED_CLONE,
        ...[...this.#fields.keys()].map((field) => promoted(stored[field], field)),
      ];
    });
  }

  #where(where) {
    return whereClause(this.#fields, where, this.#name, false);
  }
}

// Shared by `find` and `deleteWhere`: the SQL a `where` becomes, and the
// parameters beside it.
function whereClause(fields, where, name, scan) {
  if (where === null || typeof where !== "object") {
    throw new TypeError("a query is an object of fields to match");
  }
  const parts = [];
  const params = [];
  const inJs = [];
  for (const [field, test] of Object.entries(where)) {
    if (field !== "id" && !fields.has(field)) {
      if (scan) {
        inJs.push([field, test]);
        continue;
      }
      throw new TypeError(
        `${name}: ${JSON.stringify(field)} is not a declared field, so it is inside the ` +
          "document rather than beside it — declare it in `static schema`, or pass { scan: true } " +
          "to read the documents and filter here",
      );
    }
    const col = field === "id" ? "id" : column(field);
    if (test !== null && typeof test === "object" && !(test instanceof Date)) {
      for (const [op, operand] of Object.entries(test)) {
        if (op === "in") {
          if (!Array.isArray(operand) || operand.length === 0) {
            throw new TypeError(`${name}.${field}: "in" takes a non-empty array`);
          }
          parts.push(`${col} IN (${operand.map(() => "?").join(", ")})`);
          params.push(...operand.map((v) => promoted(v, field)));
          continue;
        }
        const sqlOp = OPERATORS[op];
        if (sqlOp === undefined) {
          throw new TypeError(
            `${name}.${field}: no such comparison ${JSON.stringify(op)} — ` +
              `expected one of: ${Object.keys(OPERATORS).join(", ")}, in`,
          );
        }
        parts.push(`${col} ${sqlOp} ?`);
        params.push(promoted(operand, field));
      }
      continue;
    }
    const value = field === "id" ? text(test) : promoted(test, field);
    parts.push(value === null ? `${col} IS NULL` : `${col} = ?`);
    if (value !== null) params.push(value);
  }
  return { text: parts.length ? ` WHERE ${parts.join(" AND ")}` : "", params, inJs };
}

const text = (id) => {
  if (typeof id !== "string") throw new TypeError("a document id must be a string");
  return id;
};

class Query {
  #state;
  #db;
  #name;
  #fields;
  #where;
  #scan;
  #order = [];
  #limit = null;
  #offset = 0;
  #remote;

  // `remote` is set in a shard, where there is no database: the query is built
  // and checked here as anywhere else, and what it asks is sent to the agent
  // holding the connection, which builds the same query again and runs it.
  constructor(state, db, name, fields, where, { scan = false } = {}, remote = null) {
    this.#state = state;
    this.#db = db;
    this.#name = name;
    this.#fields = fields;
    this.#where = where;
    this.#scan = scan === true;
    this.#remote = remote;
  }

  /** `sort({ ts: "desc" })`, and as many keys as you like. */
  sort(order) {
    for (const [field, direction] of Object.entries(order)) {
      if (field !== "id" && !this.#fields.has(field) && !this.#scan) {
        throw new TypeError(
          `${this.#name}: cannot sort by ${JSON.stringify(field)}, which is not a declared field`,
        );
      }
      if (direction !== "asc" && direction !== "desc") {
        throw new TypeError(`${this.#name}: a sort direction is "asc" or "desc"`);
      }
      this.#order.push([field, direction]);
    }
    return this;
  }

  limit(n) {
    this.#limit = positive(n, "limit");
    return this;
  }

  offset(n) {
    this.#offset = positive(n + 1, "offset") - 1;
    return this;
  }

  /** Every match, as an array. */
  async toArray() {
    const out = [];
    for await (const doc of this) out.push(doc);
    return out;
  }

  /** The first match, or `null`. */
  async first() {
    for await (const doc of this) return doc;
    return null;
  }

  /** How many there are. Counted by the database unless this is a scan. */
  async count() {
    if (this.#remote) return this.#remote("count", this.#spec());
    if (this.#scan) return (await this.toArray()).length;
    const { text: clause, params } = whereClause(this.#fields, this.#where, this.#name, false);
    const row = await this.#state.run(() =>
      one(this.#db, `SELECT count(*) AS n FROM ${table(this.#name)}${clause}`, params),
    );
    return row.n;
  }

  /** Matches, one at a time. */
  async *[Symbol.asyncIterator]() {
    const docs = this.#remote ? await this.#remote("toArray", this.#spec()) : await this.#fetch();
    for (const doc of docs) yield doc;
  }

  // What a shard sends for this query: everything it was told, as data.
  #spec() {
    return {
      where: this.#where,
      scan: this.#scan,
      order: this.#order,
      limit: this.#limit,
      offset: this.#offset,
    };
  }

  /** The query a shard described, rebuilt against this agent's connection. */
  static rebuild(collection, spec) {
    const query = collection.find(spec.where, { scan: spec.scan });
    for (const [field, direction] of spec.order) query.sort({ [field]: direction });
    if (spec.limit !== null) query.limit(spec.limit);
    if (spec.offset > 0) query.offset(spec.offset);
    return query;
  }

  // The whole result, read in one turn on the connection.
  //
  // Deliberately *not* streamed while the caller iterates: a cursor holds the
  // connection open across the loop body, and a loop body that touched this
  // worker's state — an `await state.set` inside a `for await` is the obvious
  // thing to write — would then be waiting on a connection its own iteration is
  // holding. `.limit()` is what bounds a large collection; the iterator stays
  // async so streaming can arrive later without changing what callers wrote.
  async #fetch() {
    const {
      text: clause,
      params,
      inJs,
    } = whereClause(this.#fields, this.#where, this.#name, this.#scan);
    const indexed = this.#order.filter(([f]) => f === "id" || this.#fields.has(f));
    const jsOrder = this.#order.filter(([f]) => f !== "id" && !this.#fields.has(f));
    const orderBy = indexed.length
      ? ` ORDER BY ${indexed
          .map(([f, d]) => `${f === "id" ? "id" : column(f)} ${d === "desc" ? "DESC" : "ASC"}`)
          .join(", ")}`
      : "";
    // A query the database can answer entirely is limited by the database. One
    // that needs documents read cannot be, since what is filtered here is not
    // known there — so the limit is applied after the filtering instead.
    const pushDown = inJs.length === 0 && jsOrder.length === 0;
    const tail =
      pushDown && this.#limit !== null ? ` LIMIT ${this.#limit} OFFSET ${this.#offset}` : "";
    const rows = await this.#state.run(async () =>
      (
        await this.#db.query(
          `SELECT doc, codec FROM ${table(this.#name)}${clause}${orderBy}${tail}`,
          params,
        )
      ).toArray(),
    );
    let docs = rows.map((row) => {
      const r = row.toObject();
      return decode(r.doc, r.codec, this.#name);
    });
    if (inJs.length > 0) docs = docs.filter((doc) => matches(doc, inJs));
    if (jsOrder.length > 0) {
      docs.sort((a, b) => {
        for (const [field, direction] of this.#order) {
          const x = a?.[field] instanceof Date ? a[field].getTime() : a?.[field];
          const y = b?.[field] instanceof Date ? b[field].getTime() : b?.[field];
          if (x === y) continue;
          const less =
            x === undefined || x === null ? true : y === undefined || y === null ? false : x < y;
          return (less ? -1 : 1) * (direction === "desc" ? -1 : 1);
        }
        return 0;
      });
    }
    if (pushDown) return docs;
    const end = this.#limit === null ? docs.length : this.#offset + this.#limit;
    return docs.slice(this.#offset, end);
  }
}

// The part of a `where` the database could not answer, applied to a document
// that has been read.
function matches(doc, inJs) {
  for (const [field, test] of inJs) {
    const value = doc?.[field];
    if (test !== null && typeof test === "object" && !(test instanceof Date)) {
      for (const [op, operand] of Object.entries(test)) {
        if (op === "in") {
          if (!operand.some((o) => same_value(value, o))) return false;
          continue;
        }
        const x = value instanceof Date ? value.getTime() : value;
        const y = operand instanceof Date ? operand.getTime() : operand;
        const ok =
          op === "eq"
            ? x === y
            : op === "ne"
              ? x !== y
              : op === "gt"
                ? x > y
                : op === "gte"
                  ? x >= y
                  : op === "lt"
                    ? x < y
                    : op === "lte"
                      ? x <= y
                      : undefined;
        if (ok === undefined) {
          throw new TypeError(`no such comparison ${JSON.stringify(op)}`);
        }
        if (!ok) return false;
      }
      continue;
    }
    if (!same_value(value, test)) return false;
  }
  return true;
}

const same_value = (a, b) =>
  a instanceof Date && b instanceof Date ? a.getTime() === b.getTime() : a === b;

// ---------------------------------------------------------------------------
// Live workers: the mailbox, the gate, and eviction
// ---------------------------------------------------------------------------

const LIFECYCLE = new Set([
  "start",
  "stop",
  "alarm",
  "constructor",
  "webSocketMessage",
  "webSocketClose",
  "webSocketError",
]);

// The workers a call came through, outermost first, as `key(cls, id)` values
// (D130). It follows the work — `await`s, timers, op callbacks — so a call made
// anywhere inside a worker's method knows it is being made from that worker.
// A `Worker` starts with an empty context, so a shard is sent the chain.
const callers = createContext({ name: "durable-callers", defaultValue: [] });

// Which workers are waiting on which (D130, amended): an edge A → B while a call
// made from A waits on B. A mailbox runs one entry at a time, so a cycle here is
// a deadlock whichever requests built it — the chain only ever sees one of them.
const waits = new Map(); // key -> Map<key, count>

function addWait(from, to) {
  let out = waits.get(from);
  if (!out) waits.set(from, (out = new Map()));
  out.set(to, (out.get(to) ?? 0) + 1);
}

function removeWait(from, to) {
  const out = waits.get(from);
  const n = (out?.get(to) ?? 0) - 1;
  if (n > 0) out.set(to, n);
  else out?.delete(to);
  if (out?.size === 0) waits.delete(from);
}

// The workers `from` waits on, in order, ending at `to` — or null if `from`
// does not (transitively) wait on `to`. `from === to` is a path of one.
function waitPath(from, to, seen = new Set()) {
  if (from === to) return [to];
  if (seen.has(from)) return null;
  seen.add(from);
  for (const next of waits.get(from)?.keys() ?? []) {
    const rest = waitPath(next, to, seen);
    if (rest !== null) return [from, ...rest];
  }
  return null;
}

const describeKey = (k) => {
  const at = k.indexOf("\u0000");
  return `${k.slice(0, at)}(${JSON.stringify(k.slice(at + 1))})`;
};

class LiveWorker {
  constructor(cls, id, db, instance, state, controller, shard = null, key = null) {
    this.cls = cls;
    this.id = id;
    this.db = db;
    this.instance = instance;
    this.state = state;
    this.controller = controller;
    // The shard running this worker's code, or null when it runs here.
    this.shard = shard;
    this.key = key ?? `${storageName(cls)}\u0000${id}`;
    // A transaction a shard has open on this worker's connection.
    this.remoteTx = null;
    this.tx = null;
    this.pending = 0;
    // True until `start()` has finished. A worker whose materialization is
    // still running has been idle since the beginning of time by the clock's
    // reckoning, and a sweep that took it would close a database the opener is
    // still using.
    this.starting = true;
    this.lastActive = Date.now();
    this.tail = Promise.resolve();
    this.closing = null;
  }

  /**
   * Runs `method` against this worker, after everything already queued. This is
   * the mailbox and the gate in one place: the result is not handed back until
   * the writes the call made are durable.
   */
  call(method, args, chain = []) {
    const within = [...chain, this.key];
    return this.enqueue(() => callers.run(within, () => this.#invoke("call", { method, args, chain: within })));
  }

  /**
   * Runs `body` as one entry in this worker's mailbox, handing it the way to
   * call `alarm()` wherever the code lives. The scheduler's whole sequence —
   * clear the alarm, run the handler, record a retry — is that one entry, so
   * the worker is busy for all of it: an idle sweep cannot close it halfway,
   * and no call can interleave with it.
   */
  alarmTurn(body) {
    const within = [this.key];
    return this.enqueue(() => body(() => callers.run(within, () => this.#invoke("alarm", { chain: within }))));
  }

  /**
   * Tells the shard the alarm time this agent just wrote for it. A shard reads
   * `state.alarm.get()` from its own copy, and the scheduler's retry is the one
   * write to the alarm that the shard did not make itself. Not a request: the
   * next thing the shard is asked arrives after it, on the same channel.
   */
  alarmChanged() {
    if (this.shard === null || this.shard.dead) return;
    const at = this.state.alarm.get();
    this.shard.worker.postMessage({ [TAG]: "alarm-sync", key: this.key, at: at && at.getTime() });
  }

  /** Runs this worker's handler for an event on one of its sockets (D133). */
  socketEvent(kind, id, payload) {
    const within = [this.key];
    const entry = socketTable.get(id);
    const tags = entry?.tags ?? [];
    const autoAt = entry?.autoAt ?? null;
    return this.enqueue(() =>
      callers.run(within, () => this.#invoke("socket", { kind, id, payload, chain: within, tags, autoAt })),
    );
  }

  #invoke(what, detail) {
    if (this.shard === null) {
      if (what === "alarm") return this.instance.alarm();
      if (what === "socket") return runSocketHandler(this.instance, detail.kind, handleFor(detail.id), detail.payload);
      const fn = this.instance[detail.method];
      if (typeof fn !== "function" || LIFECYCLE.has(detail.method)) {
        throw new TypeError(
          `${describe(this.cls, this.id)} has no method ${String(detail.method)}()`,
        );
      }
      return fn.apply(this.instance, revive(detail.args));
    }
    // A call still queued when its shard died was never sent, so it is safe to
    // run again: reported as the worker closing, which the reference answers by
    // materializing it afresh, on a shard that is alive.
    if (this.shard.dead) fail(DurableErrorCode.Shutdown, "this durable worker's shard has ended");
    return request(this.shard, { [TAG]: what, key: this.key, ...detail });
  }

  /**
   * The shard this worker was running on is gone. Nothing can be asked of it,
   * so what is left is to let go: the calls waiting are rejected by the shard's
   * own accounting, and the database handle — which is the host's — is closed.
   */
  abandon(error) {
    if (this.closing) return this.closing;
    this.controller.abort(error);
    // A transaction the shard had open is rolled back: nobody is left to end it.
    const tx = this.remoteTx;
    tx?.fail(error);
    this.remoteTx = null;
    this.closing = (async () => {
      // The rollback is statements on this connection, so it ends first.
      await tx?.done.catch(() => {});
      try {
        await this.state.close();
      } catch {
        // The state may have had a write in flight when the shard died. The
        // handle still has to be released.
      }
      await this.db.close().catch(() => {});
    })();
    return handled(this.closing);
  }

  /**
   * Puts `work` in this worker's mailbox: it runs after everything already
   * queued, and its result is not handed back until the writes it made are
   * durable. Both a method call and an alarm arrive this way, which is what
   * makes an alarm unable to interleave with a call.
   */
  enqueue(work) {
    if (this.closing) {
      return Promise.reject(
        new DurableError(
          "this durable worker is closing",
          DurableErrorCode.Shutdown,
        ),
      );
    }
    if (this.pending >= config.mailbox) {
      return Promise.reject(
        new DurableError(
          `${describe(this.cls, this.id)} has ${this.pending} calls waiting, which is its ` +
            "mailbox limit — the caller is ahead of the worker",
          DurableErrorCode.Busy,
        ),
      );
    }
    this.pending++;
    const done = this.tail.then(work, work);
    // The next call starts when this one's code has finished, not when its
    // writes have reached the disk (D128): one call at a time is a rule about
    // running code, and holding the next call for a sync made a busy worker as
    // slow as its disk. Its commit and the next call's overlap and coalesce.
    this.tail = done.then(
      () => {},
      () => {},
    );
    // The gate. Everything this call wrote is on disk before its caller is
    // told anything at all, so a crash between the two is a call that never
    // returned rather than one that lied. What it read from the call before
    // is covered too, because that call's writes are in an earlier flush.
    const gated = done.then(async (result) => {
      await this.state.committed();
      return result;
    });
    return gated.finally(() => {
      this.pending--;
      this.lastActive = Date.now();
    });
  }

  async close(reason) {
    if (this.closing) return this.closing;
    this.closing = (async () => {
      await this.tail;
      this.controller.abort(
        new DurableError(`durable worker ${reason}`, DurableErrorCode.Shutdown),
      );
      try {
        if (this.shard !== null) {
          // The shard's `stop()` may still write, and its writes find this
          // worker through the shard's map — so it leaves that map last.
          if (!this.shard.dead) {
            await request(this.shard, { [TAG]: "close", key: this.key, reason }).catch(() => {});
          }
        } else if (typeof this.instance.stop === "function") {
          await this.instance.stop(reason);
        }
      } finally {
        this.shard?.workers.delete(this.key);
        await this.state.close();
        await this.db.close();
      }
    })();
    return this.closing;
  }
}

const describe = (cls, id) => `${storageName(cls)}(${JSON.stringify(id)})`;

// ---------------------------------------------------------------------------
// Hibernatable WebSockets (D133)
// ---------------------------------------------------------------------------
//
// A durable worker's sockets belong to this agent, not to the worker's
// instance. The listeners live here, keyed to the worker, so eviction frees the
// instance and leaves its sockets connected — and the next message
// materializes the worker again and runs its `webSocketMessage` through the
// mailbox, like any call. Cloudflare's WebSocket Hibernation API, which these
// names follow, with our addressing: a socket reaches a worker as an argument,
// and the worker takes it with `ctx.acceptWebSocket`.

// A socket crossing into a worker call is this token, not a clone: a
// connection cannot be cloned, and the worker needs the same one.
const SOCKET = "__durableSocket";
// Cloudflare's limits, so code written against either fits both.
const ATTACHMENT_LIMIT = 16 * 1024;
const MAX_TAGS = 10;
const TAG_LENGTH = 256;
const AUTO_LENGTH = 2048;

// `runtime:websocket`'s server connection and the `WebSocket` global share this
// surface, and either can be handed to a worker.
const isConnection = (v) =>
  v !== null &&
  typeof v === "object" &&
  typeof v.send === "function" &&
  typeof v.close === "function" &&
  typeof v.addEventListener === "function" &&
  "binaryType" in v &&
  "bufferedAmount" in v;

const isToken = (v) => v !== null && typeof v === "object" && typeof v[SOCKET] === "number";

let socketSeq = 0;
// id -> { id, conn, owner, tags, attachment, autoAt, sends, events, handle, listening }
const socketTable = new Map();
const socketIds = new WeakMap(); // connection -> id
const ownedSockets = new Map(); // worker key -> Set<id>
const autoResponses = new Map(); // worker key -> { request, response }

/** The token a connection crosses into a call as, registering it if new. */
function offerSocket(conn) {
  let id = socketIds.get(conn);
  if (id === undefined || !socketTable.has(id)) {
    id = ++socketSeq;
    socketIds.set(conn, id);
    socketTable.set(id, {
      id,
      conn,
      owner: null,
      tags: [],
      attachment: null,
      autoAt: null,
      sends: Promise.resolve(),
      events: Promise.resolve(),
      handle: null,
      listening: false,
    });
  }
  return { [SOCKET]: id };
}

/** What a call's arguments cross as: sockets by token, the rest by clone. */
function sendable(args) {
  return args.map((a) => {
    if (isConnection(a)) return offerSocket(a);
    if (a instanceof DurableSocket || a instanceof ShardSocket) return { [SOCKET]: a.socketId };
    return structuredClone(a);
  });
}

/** A socket the call was handed and did not accept stays its caller's. */
function releaseOffered(args) {
  for (const a of args) {
    if (!isToken(a)) continue;
    const entry = socketTable.get(a[SOCKET]);
    if (entry && entry.owner === null) socketTable.delete(entry.id);
  }
}

function ownedEntry(key, ws) {
  const id = ws?.socketId;
  const entry = typeof id === "number" ? socketTable.get(id) : undefined;
  if (entry === undefined || entry.owner !== key) {
    throw new TypeError("that WebSocket has not been accepted by this durable worker");
  }
  return entry;
}

function checkTags(tags) {
  if (!Array.isArray(tags) || tags.some((t) => typeof t !== "string")) {
    throw new TypeError("acceptWebSocket(ws, tags): tags must be an array of strings");
  }
  if (tags.length > MAX_TAGS) {
    throw new TypeError(`acceptWebSocket(ws, tags): at most ${MAX_TAGS} tags a socket`);
  }
  if (tags.some((t) => t.length > TAG_LENGTH)) {
    throw new TypeError(`acceptWebSocket(ws, tags): a tag is at most ${TAG_LENGTH} characters`);
  }
  return [...tags];
}

/** Hands socket `id` to worker `key`, and starts listening on it here. */
function acceptSocket(key, id, tags) {
  const entry = socketTable.get(id);
  if (entry === undefined) {
    throw new TypeError("acceptWebSocket(ws): that WebSocket was not handed to this call");
  }
  if (entry.owner !== null && entry.owner !== key) {
    throw new TypeError(`acceptWebSocket(ws): that WebSocket already belongs to ${describeKey(entry.owner)}`);
  }
  entry.owner = key;
  entry.tags = checkTags(tags);
  let owned = ownedSockets.get(key);
  if (!owned) ownedSockets.set(key, (owned = new Set()));
  owned.add(id);
  if (!entry.listening) {
    entry.listening = true;
    // Bytes rather than a Blob, so a binary message can cross to a shard.
    entry.conn.binaryType = "arraybuffer";
    entry.conn.addEventListener("message", (e) => onSocketEvent(id, "message", e.data));
    entry.conn.addEventListener("close", (e) =>
      onSocketEvent(id, "close", { code: e.code, reason: e.reason, wasClean: e.wasClean }),
    );
    entry.conn.addEventListener("error", (e) => onSocketEvent(id, "error", e.error ?? new Error(e.message ?? "WebSocket error")));
  }
}

function forgetSocket(entry) {
  socketTable.delete(entry.id);
  ownedSockets.get(entry.owner)?.delete(entry.id);
}

// An event on a socket a worker owns. A message that is exactly the worker's
// auto-response request is answered here without waking it; anything else
// materializes the worker if it is hibernating and runs its handler through the
// mailbox. Events on one socket are delivered in order.
function onSocketEvent(id, kind, payload) {
  const entry = socketTable.get(id);
  if (entry === undefined || entry.owner === null) return;
  if (kind === "message" && typeof payload === "string") {
    const auto = autoResponses.get(entry.owner);
    if (auto !== undefined && payload === auto.request) {
      entry.conn.send(auto.response);
      entry.autoAt = new Date();
      return;
    }
  }
  const owner = entry.owner;
  entry.events = entry.events
    .then(async () => {
      const at = owner.indexOf("\u0000");
      const cls = names.get(owner.slice(0, at));
      if (cls === undefined || shuttingDown) return;
      const worker = await materialize(cls, owner.slice(at + 1));
      await worker.socketEvent(kind, id, payload);
    })
    .catch((e) => {
      console.error(`${describeKey(owner)}: its WebSocket ${kind} handler failed:`, e);
    })
    .finally(() => {
      if (kind === "close") forgetSocket(entry);
    });
}

// A send from inside a worker is a message leaving it: it waits until the
// worker's writes so far are committed (D133, as D130 does for calls), and
// sends on one socket keep their order.
function socketSend(id, data) {
  const entry = socketTable.get(id);
  if (entry === undefined) return;
  const payload = data instanceof ArrayBuffer || ArrayBuffer.isView(data) ? data.slice(0) : data;
  entry.sends = entry.sends
    .then(async () => {
      const worker = entry.owner === null ? undefined : live.get(entry.owner);
      await worker?.state.committed();
      entry.conn.send(payload);
    })
    .catch(() => {});
}

function socketClose(id, code, reason) {
  const entry = socketTable.get(id);
  if (entry === undefined) return;
  entry.sends = entry.sends.then(() => entry.conn.close(code, reason)).catch(() => {});
}

function socketAttach(id, bytes) {
  const entry = socketTable.get(id);
  if (entry !== undefined) entry.attachment = bytes;
}

function encodeAttachment(value) {
  const bytes = encode(value, "serializeAttachment(value)");
  if (bytes.byteLength > ATTACHMENT_LIMIT) {
    fail(
      DurableErrorCode.StateTooLarge,
      `serializeAttachment: ${bytes.byteLength} bytes is over the ${ATTACHMENT_LIMIT}-byte limit for an attachment`,
    );
  }
  return bytes;
}

/** Closes every socket `key` owns — the worker was deleted, or the runtime is
 * shutting down. 1001 is "going away", which a client can tell from a failure. */
function closeOwned(key, reason) {
  for (const id of [...(ownedSockets.get(key) ?? [])]) {
    const entry = socketTable.get(id);
    if (entry) {
      try {
        entry.conn.close(1001, reason);
      } catch {
        // Already closing.
      }
      forgetSocket(entry);
    }
  }
  ownedSockets.delete(key);
  autoResponses.delete(key);
}

/**
 * A worker's view of one socket it was handed or owns. The same object for the
 * same socket while the worker is live.
 */
class DurableSocket {
  #id;
  constructor(id) {
    this.#id = id;
  }
  get socketId() {
    return this.#id;
  }
  get protocol() {
    return socketTable.get(this.#id)?.conn.protocol ?? "";
  }
  send(data) {
    socketSend(this.#id, data);
  }
  close(code, reason) {
    socketClose(this.#id, code, reason);
  }
  serializeAttachment(value) {
    socketAttach(this.#id, encodeAttachment(value));
  }
  deserializeAttachment() {
    const bytes = socketTable.get(this.#id)?.attachment;
    return bytes ? decode(bytes, CODEC_STRUCTURED_CLONE, "attachment") : null;
  }
}

Object.defineProperty(DurableSocket.prototype, Symbol.toStringTag, { value: "DurableSocket" });

// The handler for an event, if the class has one. Shared by both halves.
function runSocketHandler(instance, kind, ws, payload) {
  if (kind === "message") return instance.webSocketMessage?.(ws, payload);
  if (kind === "close") return instance.webSocketClose?.(ws, payload.code, payload.reason, payload.wasClean);
  if (kind === "error") return instance.webSocketError?.(ws, payload);
  return undefined;
}

function handleFor(id) {
  const entry = socketTable.get(id);
  if (entry === undefined) return null;
  entry.handle ??= new DurableSocket(id);
  return entry.handle;
}

/** Arguments as a worker on this agent receives them: tokens become handles. */
const revive = (args) => args.map((a) => (isToken(a) ? handleFor(a[SOCKET]) : a));

function checkAutoResponse(pair) {
  if (pair === undefined || pair === null) return null;
  const { request, response } = pair;
  if (typeof request !== "string" || typeof response !== "string") {
    throw new TypeError("setWebSocketAutoResponse({ request, response }): both must be strings");
  }
  if (request.length > AUTO_LENGTH || response.length > AUTO_LENGTH) {
    throw new TypeError(`setWebSocketAutoResponse: request and response are at most ${AUTO_LENGTH} characters`);
  }
  return { request, response };
}

/** The socket half of a worker's `ctx`, for a worker running on this agent. */
function socketContext(key) {
  return {
    acceptWebSocket(ws, tags = []) {
      if (!(ws instanceof DurableSocket)) {
        throw new TypeError("acceptWebSocket(ws): pass a WebSocket this call was handed");
      }
      acceptSocket(key, ws.socketId, tags);
    },
    getWebSockets(tag) {
      const out = [];
      for (const id of ownedSockets.get(key) ?? []) {
        const entry = socketTable.get(id);
        if (entry && (tag === undefined || entry.tags.includes(tag))) out.push(handleFor(id));
      }
      return out;
    },
    getTags(ws) {
      return [...ownedEntry(key, ws).tags];
    },
    setWebSocketAutoResponse(pair) {
      const checked = checkAutoResponse(pair);
      if (checked === null) autoResponses.delete(key);
      else autoResponses.set(key, checked);
    },
    getWebSocketAutoResponse() {
      const pair = autoResponses.get(key);
      return pair ? { ...pair } : null;
    },
    getWebSocketAutoResponseTimestamp(ws) {
      return ownedEntry(key, ws).autoAt;
    },
  };
}


// Every live worker in this process, keyed by class and id. This map *is* the
// single-writer guarantee: one entry, one instance, one mailbox.
const live = new Map();
const key = (cls, id) => `${storageName(cls)}\u0000${id}`;

// Eviction runs when work arrives rather than on a timer: a repeating timer is
// a reason a process can never exit, and a script that called one durable
// worker would then sit there until it fired.
async function evictIdle() {
  const now = Date.now();
  const closeable = [...live.values()].filter((w) => w.pending === 0 && !w.closing && !w.starting);
  const idle = closeable.filter((w) => now - w.lastActive >= config.evictAfter);
  const overflow = Math.max(0, live.size - idle.length - config.maxLive);
  const lru = closeable
    .filter((w) => !idle.includes(w))
    .sort((a, b) => a.lastActive - b.lastActive)
    .slice(0, overflow);
  for (const worker of [...idle, ...lru]) await evict(worker, "idle");
}

// While a worker is closing it is already out of `live`, so nothing finds it —
// which is the point, since it must take no further calls. What must not happen
// is the *next* materialization opening a second connection to the same file
// while the first is still flushing, so the closing is left where the opener
// looks for it.
//
// The same holds however the closing began. A worker whose shard died may still
// have its last write in flight, and a second connection opened beside it was
// refused as locked, or read the state from before that write (D307).
const closing = new Map(); // key -> promise

function leaveClosing(k, done) {
  const entry = handled(done).then(
    () => {},
    () => {},
  );
  closing.set(k, entry);
  void entry.then(() => {
    if (closing.get(k) === entry) closing.delete(k);
  });
}

async function evict(worker, reason) {
  const k = key(worker.cls, worker.id);
  live.delete(k);
  const done = (async () => {
    try {
      await worker.close(reason);
    } finally {
      await touch(worker.cls, worker.id, worker.state.bytes);
    }
  })();
  leaveClosing(k, done);
  await done;
}

// Writes the catalog's copy of a worker's alarm. `early` is the first of the two
// writes `State.#setAlarm` makes: it only ever moves the time *earlier*, so the
// window between them cannot lose an alarm that was already indexed.
async function indexAlarm(name, id, at, early) {
  const db = await registryDb();
  await retryBusy(() =>
    onCatalog(() =>
      db.execute(
        early
          ? sql`UPDATE worker SET next_alarm = MIN(COALESCE(next_alarm, ${at}), ${at})
                WHERE class = ${name} AND id = ${id}`
          : sql`UPDATE worker SET next_alarm = ${at} WHERE class = ${name} AND id = ${id}`,
      ),
    ),
  );
  wakeScheduler();
}

async function touch(cls, id, bytes) {
  if (!registry) return;
  try {
    await retryBusy(() =>
      onCatalog(() =>
        registry.db.execute(
          sql`UPDATE worker SET last_active = ${Date.now()}, bytes = ${bytes}
              WHERE class = ${storageName(cls)} AND id = ${id}`,
        ),
      ),
    );
  } catch {
    // The catalog is bookkeeping, not state. A worker whose `last_active` is
    // behind is a worker with a stale row, not a worker that lost anything.
  }
}

// ---------------------------------------------------------------------------
// Materialization
// ---------------------------------------------------------------------------

// Set only while the runtime is constructing an instance. It is what makes
// `new Room()` from a program throw while `super()` from a subclass constructor
// — which takes no arguments and must not have to pass any — works.
let materializing = null;

let shuttingDown = false;
const inFlight = new Map(); // key -> promise of a LiveWorker

async function materialize(cls, id) {
  if (shuttingDown) {
    fail(DurableErrorCode.Shutdown, "the durable-worker runtime is shutting down");
  }
  const k = key(cls, id);
  const held = live.get(k);
  if (held && !held.closing) {
    held.lastActive = Date.now();
    return held;
  }
  const pending = inFlight.get(k);
  if (pending) return pending;

  const starting = (async () => {
    const db = await registryDb();
    await closing.get(k);
    await evictIdle();

    const name = storageName(cls);
    const collections = schemaOf(cls);
    const file = fileKey(id);
    const dir = `${registry.dir}/${name}/${file.slice(0, 2)}`;
    await mkdir(dir, { recursive: true });
    const path = `${dir}/${file}.db`;

    const store = await open(path);
    let worker;
    try {
      // Opening a worker for the first time is its tables, its id and its
      // collections — one commit, not one per statement. On a disk where a
      // commit is an fsync, that is most of what a new worker costs.
      let rows;
      let meta;
      await retryBusy(() =>
        store.transaction(async () => {
          for (const ddl of WORKER_SCHEMA) await store.execute(ddl);
          const stored = await one(store, sql`SELECT value FROM _meta WHERE key = 'id'`);
          if (stored === null) {
            await store.execute(sql`INSERT INTO _meta (key, value) VALUES ('id', ${id})`);
          } else if (stored.value !== id) {
            fail(
              DurableErrorCode.IdCollision,
              `${JSON.stringify(id)} and ${JSON.stringify(stored.value)} both hash to ${file}`,
            );
          }
          rows = await (await store.query("SELECT key, value, codec FROM _state")).toArray();
          meta = new Map(
            (await (await store.query("SELECT key, value FROM _meta")).toArray()).map((r) => {
              const m = r.toObject();
              return [m.key, m.value];
            }),
          );
          await ensureCollections(store, collections, meta.get("schema"));
        }),
      );
      const alarm = meta.has("alarm") ? Number(meta.get("alarm")) : null;
      const state = new State(store, {
        rows: rows.map((r) => r.toObject()),
        alarm,
        attempt: Number(meta.get("alarm_attempt") ?? 0),
        index: (at, early) => indexAlarm(name, id, at, early),
        collections,
        remote: config.shards > 0,
      });

      const now = Date.now();
      await retryBusy(() =>
        onCatalog(() =>
          db.execute(
            // The alarm is written here as well as by `state.alarm.set`: the
            // worker's own file is the truth and the catalog only an index, so
            // opening one is the moment to make the index agree again — which
            // is how a crash between the two writes is repaired.
            sql`INSERT INTO worker (class, id, file, created_at, last_active, bytes, next_alarm)
                VALUES (${name}, ${id}, ${file}, ${now}, ${now}, ${state.bytes}, ${alarm})
                ON CONFLICT(class, id) DO UPDATE SET last_active = excluded.last_active,
                                                     next_alarm = excluded.next_alarm`,
          ),
        ),
      );

      const controller = new AbortController();
      const pool = config.shards > 0 ? await shardPool() : null;
      if (pool === null) {
        const ctx = Object.freeze({ id, name, signal: controller.signal, ...socketContext(k) });
        materializing = { id, state, ctx };
        let instance;
        try {
          instance = new cls();
        } finally {
          materializing = null;
        }
        state.alarmHandler = typeof instance.alarm === "function";
        worker = new LiveWorker(cls, id, store, instance, state, controller);
        live.set(k, worker);
        // `start()` runs before the mailbox opens rather than as its first
        // entry: every caller is already waiting on this materialization, so
        // there is nothing to get ahead of, and a `start` that throws must
        // leave no worker behind rather than one whose first call reports
        // somebody else's failure.
        try {
          if (typeof instance.start === "function") {
            await callers.run([k], () => instance.start());
          }
        } finally {
          worker.starting = false;
        }
      } else {
        // A shard lost since the pool was ready leaves its slot empty until
        // the pool is refilled, which asking for it again does.
        let shard = placement(pool, name, id);
        while (shard === null) shard = placement(await shardPool(), name, id);
        worker = new LiveWorker(cls, id, store, null, state, controller, shard, k);
        live.set(k, worker);
        shard.workers.set(k, worker);
        try {
          const opened = await request(shard, {
            [TAG]: "open",
            key: k,
            name,
            id,
            alarm,
            state: [...state.encodedEntries()],
            sockets: [...(ownedSockets.get(k) ?? [])].map((sid) => {
              const entry = socketTable.get(sid);
              return { id: sid, tags: entry.tags, attachment: entry.attachment, autoAt: entry.autoAt };
            }),
            auto: autoResponses.get(k) ?? null,
          });
          state.alarmHandler = opened.alarm === true;
        } finally {
          worker.starting = false;
        }
      }
    } catch (e) {
      live.delete(k);
      worker?.shard?.workers.delete(k);
      await store.close().catch(() => {});
      throw e;
    }
    return worker;
  })();

  inFlight.set(k, starting);
  try {
    return await starting;
  } finally {
    inFlight.delete(k);
  }
}

// ---------------------------------------------------------------------------
// The base class, and the reference a program actually holds
// ---------------------------------------------------------------------------

const NAME_PATTERN = /^[A-Za-z0-9_-]{1,64}$/;
const names = new Map(); // storage name -> class

function storageName(cls) {
  const name = cls.durableName ?? cls.name;
  if (typeof name !== "string" || !NAME_PATTERN.test(name)) {
    throw new TypeError(
      `${cls.name || "a durable worker"} needs a storage name matching ${NAME_PATTERN} — ` +
        'set `static durableName = "…"`',
    );
  }
  const claimed = names.get(name);
  if (claimed === undefined) names.set(name, cls);
  else if (claimed !== cls) {
    throw new TypeError(
      `two classes both store as ${JSON.stringify(name)} — give one a distinct ` +
        "`static durableName`",
    );
  }
  return name;
}

function checkId(id) {
  if (typeof id !== "string") throw new TypeError("a durable worker id must be a string");
  if (id.length === 0 || id.length > 512) {
    throw new TypeError("a durable worker id must be 1 to 512 characters");
  }
  if (id.includes("\u0000")) throw new TypeError("a durable worker id must not contain NUL");
  return id;
}

const NOT_A_METHOD = new Set(["then", "catch", "finally", "toJSON", "constructor", "inspect"]);

// A reference is a proxy rather than a generated object: the methods it forwards
// are the class's, and a class that gains one later should not need this file to
// have known about it.
function reference(cls, id) {
  const methods = new Map();
  return new Proxy(Object.freeze({ id }), {
    get(target, property) {
      if (property === "id") return id;
      // A reference must not be a thenable: `await ref` would otherwise call a
      // method named `then` on the worker, which is a hang wearing an await's
      // clothes. Nor may it answer to the names every printer and serializer
      // probes for before it prints something.
      if (typeof property !== "string" || NOT_A_METHOD.has(property)) return undefined;
      let call = methods.get(property);
      if (!call) {
        call = async (...args) => {
          // Arguments and results cross by structured clone even though nothing
          // crosses a thread yet. What may be passed is then the same rule
          // everywhere, rather than one that tightens the day a worker moves to
          // a shard.
          // A WebSocket crosses as a token instead (D133): it cannot be
          // cloned, and the worker has to be able to take this very one.
          const sent = sendable(args);
          const chain = callers.get();
          const target = `${storageName(cls)}\u0000${id}`;
          if (chain.includes(target)) {
            fail(
              DurableErrorCode.Cycle,
              `${[...chain, target].map(describeKey).join(" → ")} is a cycle: the first worker ` +
                "is busy until the last returns, so this call could never be answered",
            );
          }
          // In a shard the workers are not here: the call is made by the agent
          // that holds them, which is also where the one it names may be running.
          // The caller's writes go first, on the same ordered channel, so the
          // host's gate below has them.
          if (inShard) {
            residents.get(chain.at(-1))?.state.send();
            return ask({ [TAG]: "ref", name: storageName(cls), id, method: property, args: sent, chain });
          }
          // A call from inside a worker is a message leaving it, and nothing
          // leaves ahead of the disk: the caller's writes so far are committed
          // before the callee runs (D130).
          if (chain.length > 0) await live.get(chain.at(-1))?.state.committed();
          // And a cycle across requests: the caller is about to wait on the
          // target, so refuse if the target is already (through any number of
          // workers) waiting on the caller. Checked and recorded with nothing
          // in between, so two calls cannot both slip past it.
          const caller = chain.at(-1);
          if (caller !== undefined) {
            const around = waitPath(target, caller);
            if (around !== null) {
              fail(
                DurableErrorCode.Cycle,
                `${[caller, ...around].map(describeKey).join(" → ")} is a cycle: each of these ` +
                  "workers is busy until the next one answers, so this call could never be answered",
              );
            }
            addWait(caller, target);
          }
          // A worker can be closed between being materialized and being called
          // — an idle sweep on somebody else's call is enough. That is this
          // layer's business, not the caller's, so it is materialized again
          // rather than reported. Once: a second refusal is a real one.
          try {
            for (let attempt = 0; ; attempt++) {
              const worker = await materialize(cls, id);
              try {
                return structuredClone(await worker.call(property, sent, chain));
              } catch (e) {
                if (attempt > 0 || e?.code !== DurableErrorCode.Shutdown || shuttingDown) throw e;
              }
            }
          } finally {
            releaseOffered(sent);
            if (caller !== undefined) removeWait(caller, target);
          }
        };
        methods.set(property, call);
      }
      return call;
    },
    set() {
      throw new TypeError("a durable worker reference is read-only");
    },
  });
}

/**
 * The base class of every durable worker.
 *
 * Extend it, add methods, and address one by id. The runtime materializes it on
 * first use, runs one call at a time against it, and closes it when it has been
 * idle — its state outliving all of that.
 */
class DurableWorker {
  #state;
  #ctx;

  constructor() {
    if (materializing === null) {
      throw new TypeError(
        "a durable worker is addressed, not constructed — use " +
          `${new.target?.name ?? "TheClass"}.get(id)`,
      );
    }
    this.#state = materializing.state;
    this.#ctx = materializing.ctx;
  }

  /** This worker's key/value state. */
  get state() {
    return this.#state;
  }

  /** The id it was addressed by. */
  get id() {
    return this.#ctx.id;
  }

  /** `{ id, name, signal }` — `signal` aborts when this worker is being closed,
   * so long work can stop rather than be abandoned. */
  get ctx() {
    return this.#ctx;
  }

  /** A reference to the worker of this class with `id`. Nothing is opened until
   * a method is called on it. */
  static get(id) {
    storageName(this);
    schemaOf(this);
    return reference(this, checkId(id));
  }

  /** Closes the worker if it is live, then deletes its state for good. */
  static async delete(id) {
    checkId(id);
    const name = storageName(this);
    if (inShard) return ask({ [TAG]: "class", name, op: "delete", args: [id] });
    const db = await registryDb();
    const held = live.get(key(this, id));
    if (held) await evict(held, "deleted");
    // Or closing already: idle, or its shard was lost.
    else await closing.get(key(this, id));
    closeOwned(key(this, id), "deleted");
    const file = fileKey(id);
    const dir = `${registry.dir}/${name}/${file.slice(0, 2)}`;
    for (const suffix of ["", "-wal", "-shm"]) {
      await remove(`${dir}/${file}.db${suffix}`).catch(() => {});
    }
    const result = await retryBusy(() =>
      onCatalog(() => db.execute(sql`DELETE FROM worker WHERE class = ${name} AND id = ${id}`)),
    );
    return result.changes > 0;
  }

  /** The ids of this class's workers that have state, most recently active
   * first. Reads the catalog — a worker need not be live to be listed. */
  static async list({ limit = 100, after } = {}) {
    const name = storageName(this);
    if (inShard) return ask({ [TAG]: "class", name, op: "list", args: [{ limit, after }] });
    const db = await registryDb();
    const rows = await onCatalog(async () =>
      (
        await db.query(
          sql`SELECT id, created_at, last_active, bytes FROM worker
              WHERE class = ${name} AND (${after ?? null} IS NULL OR last_active < ${after ?? null})
              ORDER BY last_active DESC LIMIT ${positive(limit, "limit")}`,
        )
      ).toArray(),
    );
    return rows.map((row) => {
      const r = row.toObject();
      // A live worker's row is behind by construction — the catalog is written
      // when it opens and when it closes, not on every write — so what is live
      // answers for itself.
      const held = live.get(`${name}\u0000${r.id}`);
      return {
        id: r.id,
        createdAt: new Date(r.created_at),
        lastActive: new Date(held?.lastActive ?? r.last_active),
        bytes: held ? held.state.bytes : r.bytes,
        live: held !== undefined,
      };
    });
  }
}

Object.defineProperty(DurableWorker.prototype, Symbol.toStringTag, {
  value: "DurableWorker",
  configurable: true,
});

// ---------------------------------------------------------------------------
// Shards
// ---------------------------------------------------------------------------
//
// A shard is a `Worker` — a thread and an isolate of its own — that runs the
// class's code. The storage does not move: the host agent keeps every database
// handle, and a shard reaches it by message. That is what lets a shard hold
// **no filesystem capability**, and it is what keeps one writer per file.
//
// What a shard costs is a hop (tens of microseconds) on a write, which is
// nothing beside a commit. What it buys is a failure domain: a memory ceiling
// that ends one shard rather than the process, and a watchdog that can
// `terminate()` an isolate stuck in a loop — which cannot be done to the agent
// the server itself is running on.
//
// The shard's entry module is the application's own, the one `configure` named:
// importing it defines the classes, and its import of `runtime:workers` is what
// installs the other half of this protocol (see "Inside a shard"). So there is
// no generated entry and no second file to keep in step.
//
// An idle shard is not a reason for the process to stay up. It is referenced
// only while something here is waiting on it — the rule eviction follows, for
// the same reason: a script that used a sharded worker once still exits.

// Everything crossing the boundary carries this, so an application's own
// messages are never taken for the protocol's.
const TAG = "__durable";
// And a shard is named as one, so an application's own `Worker` — one that
// happens to import this module — never answers as a shard.
const SHARD_NAME = "durable-shard-";
// How often a busy shard is asked whether it still returns to its event loop,
// and how many answers it may miss before it is ended.
const HEARTBEAT = 1000;
const MISSED_BEATS = 3;
// How long a new shard has to evaluate its module and say it is listening.
const STARTUP = 30_000;

const inShard =
  typeof DedicatedWorkerGlobalScope === "function" &&
  globalThis instanceof DedicatedWorkerGlobalScope &&
  String(globalThis.name).startsWith(SHARD_NAME);

let shards = null; // { workers: Array<shard | null>, ready, filling, stopping }

// The pool is filled on first use and refilled on the next use after a shard is
// lost — lazily, so a module that fails on every start is a failing call rather
// than a restart loop.
function shardPool() {
  shards ??= { workers: new Array(config.shards).fill(null), ready: null, filling: false, stopping: false };
  const pool = shards;
  pool.ready ??= handled(
    (async () => {
      pool.filling = true;
      const permissions = [...new Set(["imports", ...config.permissions])];
      try {
        // Until nothing is missing: a shard lost while another was starting
        // is picked up here rather than by a second fill racing this one.
        for (let index; (index = pool.workers.indexOf(null)) >= 0; ) {
          pool.workers[index] = await startShard(index, config.module, permissions);
        }
      } finally {
        pool.filling = false;
      }
      return pool;
    })().catch((e) => {
      pool.ready = null;
      throw e;
    }),
  );
  return pool.ready;
}

async function startShard(index, module, permissions) {
  const worker = new Worker(module, { name: `${SHARD_NAME}${index}`, permissions });
  const shard = {
    index,
    worker,
    seq: 0,
    waiting: new Map(), // seq -> { resolve, reject }; 0 is the startup
    workers: new Map(), // key -> LiveWorker, the workers placed here
    beat: 0,
    answered: 0,
    dead: false,
  };
  worker.addEventListener("message", (event) => {
    const message = event.data;
    if (message === null || typeof message !== "object" || !(TAG in message)) return;
    void onShardMessage(shard, message);
  });
  worker.addEventListener("error", (event) => {
    // Claimed when somebody is waiting to hear it — they are told, as
    // ERR_DURABLE_SHARD_LOST. A shard that fails between calls has nobody to
    // tell, so its failure is left to reach the console.
    if (shard.waiting.size > 0) event.preventDefault();
    loseShard(shard, event.error ?? new Error(event.message));
  });
  // Messages sent before the shard is listening would be dispatched to nobody,
  // so the first word is the shard's: it says "ready" once its half of the
  // protocol is installed.
  const ready = new Promise((resolve, reject) => wait(shard, 0, { resolve, reject }));
  const timer = setTimeout(
    () =>
      loseShard(
        shard,
        new Error(
          `${module} did not start within ${STARTUP}ms — it must import runtime:workers, ` +
            "and its top-level code must finish",
        ),
      ),
    STARTUP,
  );
  try {
    await ready;
    await request(shard, {
      [TAG]: "hello",
      module,
      limits: { valueLimit: config.valueLimit, stateLimit: config.stateLimit },
    });
  } catch (e) {
    loseShard(shard, e);
    throw e;
  } finally {
    clearTimeout(timer);
  }
  return shard;
}

// A shard is a reason to stay alive exactly while something is waiting on it.
function wait(shard, seq, waiter) {
  if (shard.waiting.size === 0) shard.worker.ref();
  shard.waiting.set(seq, waiter);
}

function settle(shard, seq) {
  const waiter = shard.waiting.get(seq);
  shard.waiting.delete(seq);
  if (shard.waiting.size === 0 && !shard.dead) shard.worker.unref();
  return waiter;
}

function request(shard, message) {
  if (shard.dead) {
    return Promise.reject(new DurableError("this shard is gone", DurableErrorCode.ShardLost));
  }
  const seq = ++shard.seq;
  return new Promise((resolve, reject) => {
    wait(shard, seq, { resolve, reject });
    try {
      shard.worker.postMessage({ ...message, seq });
    } catch (e) {
      settle(shard, seq);
      reject(e);
      return;
    }
    watch();
  });
}

// An answer, which either side sends for a request the other made. A result
// that cannot be cloned is that request's failure, not the channel's.
function reply(port, seq, result, error) {
  try {
    port.postMessage({ [TAG]: "reply", seq, result, error });
  } catch (e) {
    port.postMessage({ [TAG]: "reply", seq, result: undefined, error: describeError(e) });
  }
}

// Everything a shard says. Requests it makes of this agent — a write, a query,
// a transaction, a call to another worker — are answered on the same channel,
// keyed by the sequence number it chose.
async function onShardMessage(shard, message) {
  const kind = message[TAG];
  if (kind === "ready") {
    settle(shard, 0)?.resolve();
    return;
  }
  if (kind === "reply") {
    const waiter = settle(shard, message.seq);
    if (waiter === undefined) return;
    if (message.error) waiter.reject(rebuild(message.error));
    else waiter.resolve(message.result);
    return;
  }
  if (kind === "pong") {
    shard.answered = Math.max(shard.answered, message.n);
    return;
  }
  let result;
  let failure = null;
  try {
    result = await hostSide(shard, message);
  } catch (e) {
    failure = describeError(e);
  }
  if (shard.dead) return;
  reply(shard.worker, message.seq, result, failure);
}

const COLLECTION_OPS = new Set(["insert", "insertMany", "get", "update", "delete", "deleteWhere", "find"]);

// The half of the state API that has to happen where the database is.
//
// A `write` must reach `writeRemote` without an `await` in front of it: that
// is what puts a shard's writes on the dirty set in the order they arrived.
async function hostSide(shard, message) {
  const kind = message[TAG];
  if (kind === "ref") {
    // A worker calling another. It is addressed here, where the workers are,
    // so the one it names runs wherever it is placed — possibly the same shard.
    const cls = await classNamed(message.name);
    return callers.run(message.chain ?? [], () =>
      reference(cls, message.id)[message.method](...message.args),
    );
  }
  if (kind === "class") {
    const cls = await classNamed(message.name);
    if (message.op === "delete") return cls.delete(...message.args);
    if (message.op === "list") return cls.list(...message.args);
    throw new TypeError(`unknown durable class operation ${JSON.stringify(message.op)}`);
  }
  if (kind === "ws-op") {
    // A sharded worker's socket operation, done here where the socket is.
    // Checked against ownership, since a message is only as good as its key.
    const entry = message.id === undefined ? undefined : socketTable.get(message.id);
    switch (message.op) {
      case "accept":
        return acceptSocket(message.key, message.id, message.tags);
      case "auto":
        if (message.pair === null) autoResponses.delete(message.key);
        else autoResponses.set(message.key, message.pair);
        return null;
    }
    if (entry === undefined || entry.owner !== message.key) {
      throw new TypeError("that WebSocket has not been accepted by this durable worker");
    }
    if (message.op === "send") return socketSend(message.id, message.data);
    if (message.op === "close") return socketClose(message.id, message.code, message.reason);
    if (message.op === "attach") return socketAttach(message.id, message.bytes);
    throw new TypeError(`unknown socket operation ${JSON.stringify(message.op)}`);
  }
  const worker = shard.workers.get(message.key);
  if (worker === undefined) {
    fail(DurableErrorCode.Shutdown, "this durable worker is no longer open");
  }
  const state = worker.state;
  switch (kind) {
    case "write":
      return state.writeRemote(message.puts, message.dels);
    case "alarm-set":
      return message.at === null ? state.alarm.delete() : state.alarm.set(message.at);
    case "collection": {
      if (!COLLECTION_OPS.has(message.op)) {
        throw new TypeError(`unknown collection operation ${JSON.stringify(message.op)}`);
      }
      const collection = state.collection(message.name);
      if (message.op === "find") {
        const query = Query.rebuild(collection, message.spec);
        return message.terminal === "count" ? query.count() : query.toArray();
      }
      return collection[message.op](...message.args);
    }
    case "tx-begin": {
      if (worker.remoteTx !== null) {
        throw new TypeError("a transaction is already open on this durable worker");
      }
      const tx = await state.remoteTransaction();
      if (shard.dead) {
        // Lost while it began: `abandon` had no transaction to end.
        tx.fail?.(new DurableError("this shard is gone", DurableErrorCode.ShardLost));
        return null;
      }
      worker.remoteTx = tx;
      return null;
    }
    case "tx-end": {
      const tx = worker.remoteTx;
      worker.remoteTx = null;
      if (tx === null) throw new TypeError("no transaction is open on this durable worker");
      if (message.ok) tx.finish();
      else tx.fail(rebuild(message.error));
      await tx.done;
      return null;
    }
    default:
      throw new TypeError(`unknown durable message ${JSON.stringify(kind)}`);
  }
}

// A class a shard names by its storage name. Usually one this agent has already
// addressed; one it has not is found where the shards found it, in `module`.
async function classNamed(name) {
  if (!names.has(name)) await registerExports(config.module);
  const cls = names.get(name);
  if (cls === undefined) {
    throw new TypeError(
      `no durable worker class stored as ${JSON.stringify(name)} is exported by ${config.module}`,
    );
  }
  return cls;
}

// Registers every durable-worker class `module` exports under its storage name.
async function registerExports(module) {
  if (module === null) return;
  const exports = await import(module);
  for (const value of Object.values(exports)) {
    if (typeof value !== "function" || !Object.prototype.isPrototypeOf.call(DurableWorker, value)) {
      continue;
    }
    try {
      storageName(value);
    } catch {
      // A class with an unusable name is reported by the line that addresses it.
    }
  }
}

// A shard that failed, for any of the three reasons one can: it threw where
// nothing was catching, it ran out of memory, or it stopped answering. Its
// workers are dropped — their state is on disk, so they come back on the next
// call — and the pool is refilled when it is next needed.
function loseShard(shard, error) {
  if (shard.dead) return;
  shard.dead = true;
  const lost =
    error?.code === DurableErrorCode.ShardLost
      ? error
      : new DurableError(
          `the shard running this durable worker ended: ${error?.message ?? error}`,
          DurableErrorCode.ShardLost,
          { cause: error },
        );
  for (const waiter of shard.waiting.values()) waiter.reject(lost);
  shard.waiting.clear();
  for (const [key, worker] of shard.workers) {
    if (live.get(key) === worker) live.delete(key);
    // One already closing is an eviction's, which has left it there itself.
    if (worker.closing === null) leaveClosing(key, worker.abandon(lost));
  }
  shard.workers.clear();
  try {
    shard.worker.terminate();
  } catch {
    // Already gone, which is the case this is cleaning up after.
  }
  if (shards === null) return;
  const index = shards.workers.indexOf(shard);
  if (index < 0) return;
  shards.workers[index] = null;
  if (!shards.filling && !shards.stopping) shards.ready = null;
}

// Which shard a worker runs on. The answer has to be the same every time — a
// worker's state is one file, and two shards holding one worker would be two
// states — so it is a hash of the id rather than a queue.
function placement(pool, name, id) {
  const digest = fileKey(`${name} ${id}`);
  return pool.workers[Number.parseInt(digest.slice(0, 8), 16) % pool.workers.length];
}

// The heartbeat, running only while some shard has work outstanding — an idle
// shard has nothing to be stuck in, and an interval with nothing to watch would
// keep the process up. A shard busy with a call still answers, since the reply
// is a message and its loop is free between statements, so a run of misses
// means the isolate is not returning to its loop at all: no amount of waiting
// fixes that, and `terminate()` is the only thing that ends it.
let watchdog = null;

function watch() {
  if (watchdog !== null) return;
  watchdog = setInterval(() => {
    let busy = false;
    for (const shard of shards?.workers ?? []) {
      if (shard === null || shard.dead || shard.waiting.size === 0) continue;
      busy = true;
      if (shard.beat - shard.answered >= MISSED_BEATS) {
        loseShard(
          shard,
          new Error(
            `it did not return to its event loop for ${MISSED_BEATS * HEARTBEAT}ms, and was terminated`,
          ),
        );
        continue;
      }
      shard.beat++;
      shard.worker.postMessage({ [TAG]: "ping", n: shard.beat });
    }
    if (!busy) stopWatching();
  }, HEARTBEAT);
}

function stopWatching() {
  if (watchdog === null) return;
  clearInterval(watchdog);
  watchdog = null;
}

// Errors have to cross as data. The class is rebuilt on the other side for the
// standard ones, and the `code` travels regardless — which is the discriminator
// this runtime's failures are meant to be told apart by.
function describeError(e) {
  if (e === null || typeof e !== "object") return { name: "Error", message: String(e) };
  return {
    name: e.name ?? "Error",
    message: e.message ?? String(e),
    code: e.code,
    stack: e.stack,
    dom: e instanceof DOMException,
  };
}

function rebuild(shape) {
  let error;
  if (shape.dom) {
    error = new DOMException(shape.message, shape.name);
  } else if (shape.name === "DurableError") {
    error = new DurableError(shape.message, shape.code);
  } else {
    const Class = globalThis[shape.name];
    if (typeof Class === "function" && Class.prototype instanceof Error) {
      error = new Class(shape.message);
    } else {
      error = new Error(shape.message);
      error.name = shape.name;
    }
    if (shape.code !== undefined) error.code = shape.code;
  }
  if (shape.stack !== undefined) {
    try {
      error.stack = shape.stack;
    } catch {
      // A stack that cannot be set is only a worse stack.
    }
  }
  return error;
}

// ---------------------------------------------------------------------------
// Inside a shard
// ---------------------------------------------------------------------------
//
// The other half: what a shard does with what it is sent. It holds each
// worker's instance and a resident copy of its keys, so reads stay synchronous
// here exactly as they are on the host; every write, query and transaction is a
// request to the agent that holds the file.

const toHost = { seq: 0, waiting: new Map() };
const residents = new Map(); // key -> { cls, id, instance, state, controller }

function ask(message) {
  const seq = ++toHost.seq;
  return new Promise((resolve, reject) => {
    toHost.waiting.set(seq, { resolve, reject });
    try {
      globalThis.postMessage({ ...message, seq });
    } catch (e) {
      toHost.waiting.delete(seq);
      reject(e);
    }
  });
}

/**
 * A durable worker's state as its shard sees it: the same interface as
 * `State`, with the keys held here as they are there and everything that
 * touches the file sent to the agent that owns it.
 */
class ShardState {
  #key;
  #values = new Map(); // key -> { value, decoded, bytes, encoded }
  #bytes = 0;
  #puts = new Map();
  #dels = new Set();
  #outgoing = null;
  #inflight = new Set();
  #alarm;
  #handler = null;
  #collections;
  #opened = new Map();
  #closed = false;
  #tx = false;
  #undo = null; // as `State`'s: what a rollback puts back in the cache

  constructor(key, { entries, alarm, collections }) {
    this.#key = key;
    this.#alarm = alarm;
    this.#collections = collections;
    for (const [k, bytes] of entries) {
      this.#values.set(k, { value: undefined, decoded: false, bytes: bytes.byteLength, encoded: bytes });
      this.#bytes += bytes.byteLength;
    }
    this.alarm = Object.freeze({
      get: () => this.#alarm && new Date(this.#alarm),
      set: (when) => this.#setAlarm(when),
      delete: () => this.#setAlarm(null),
    });
  }

  #link(kind, detail) {
    return ask({ [TAG]: kind, key: this.#key, ...detail });
  }

  #open() {
    if (this.#closed) {
      fail(DurableErrorCode.Shutdown, "this durable worker has been evicted");
    }
  }

  #check(key) {
    if (typeof key !== "string") throw new TypeError("a state key must be a string");
    if (key.length === 0) throw new TypeError("a state key must not be empty");
    return key;
  }

  #read(key) {
    const held = this.#values.get(key);
    if (held === undefined) return undefined;
    if (!held.decoded) {
      held.value = decode(held.encoded, CODEC_STRUCTURED_CLONE, key);
      held.decoded = true;
    }
    return held.value;
  }

  get(key) {
    this.#open();
    return this.#read(this.#check(key));
  }

  has(key) {
    this.#open();
    return this.#values.has(this.#check(key));
  }

  set(key, value) {
    this.#open();
    this.#write(this.#check(key), value);
    return this.#schedule();
  }

  setMany(entries) {
    this.#open();
    const pairs = entries instanceof Map ? [...entries] : Object.entries(entries ?? {});
    for (const [key, value] of pairs) this.#write(this.#check(key), value);
    return this.#schedule();
  }

  delete(key) {
    this.#open();
    this.#remove(this.#check(key));
    return this.#schedule();
  }

  deleteMany(keys) {
    this.#open();
    for (const key of keys) this.#remove(this.#check(key));
    return this.#schedule();
  }

  clear() {
    this.#open();
    return this.deleteMany([...this.#values.keys()]);
  }

  getMany(keys) {
    this.#open();
    const out = new Map();
    for (const key of keys) out.set(key, this.#read(this.#check(key)));
    return out;
  }

  keys(options = {}) {
    this.#open();
    const { prefix, start, end, limit, reverse = false } = options;
    let keys = [...this.#values.keys()].sort();
    if (prefix !== undefined) keys = keys.filter((k) => k.startsWith(prefix));
    if (start !== undefined) keys = keys.filter((k) => k >= start);
    if (end !== undefined) keys = keys.filter((k) => k < end);
    if (reverse) keys.reverse();
    if (limit !== undefined) keys = keys.slice(0, positive(limit, "limit"));
    return keys;
  }

  list(options = {}) {
    return this.keys(options).map((key) => [key, this.#read(key)]);
  }

  get size() {
    return this.#values.size;
  }

  get bytes() {
    return this.#bytes;
  }

  /** Sends the writes waiting to go, without waiting for the host to commit
   * them. A call's answer follows them on the same ordered channel, and the
   * host's gate does the waiting (D128). */
  send() {
    this.#send();
  }

  /** Resolves once every write made so far has been committed by the host. */
  async sync() {
    while (this.#outgoing || this.#inflight.size > 0) {
      await this.#outgoing;
      await Promise.all([...this.#inflight]);
    }
  }

  collection(name) {
    this.#open();
    const declared = this.#collections.get(name);
    if (declared === undefined) {
      const known = [...this.#collections.keys()];
      throw new TypeError(
        `no collection ${JSON.stringify(name)} is declared on this durable worker` +
          (known.length ? ` — it has ${known.map((n) => JSON.stringify(n)).join(", ")}` : ""),
      );
    }
    let held = this.#opened.get(name);
    if (held === undefined) {
      held = new ShardCollection((kind, detail) => this.#link(kind, detail), name, declared);
      this.#opened.set(name, held);
    }
    return held;
  }

  /**
   * The host opens the transaction and holds its connection while `work` runs
   * here; everything `work` sends meanwhile joins it, and the host is told how
   * it ended. What `work` threw is what the caller sees, not its copy.
   */
  async transaction(work) {
    this.#open();
    if (this.#tx) throw new TypeError(NESTED_TRANSACTION);
    this.#tx = true;
    try {
      await this.sync();
      await this.#link("tx-begin", {});
      this.#undo = new Map();
      const bytes = this.#bytes;
      let value;
      try {
        value = await work();
        await this.sync();
      } catch (e) {
        await this.sync().catch(() => {});
        await this.#link("tx-end", { ok: false, error: describeError(e) }).catch(() => {});
        this.#rollBack(bytes);
        throw e;
      }
      try {
        await this.#link("tx-end", { ok: true });
      } catch (e) {
        this.#rollBack(bytes);
        throw e;
      }
      return value;
    } finally {
      this.#tx = false;
      this.#undo = null;
    }
  }

  // The host rolled the transaction back: every write it carried is gone, so
  // the cache goes back to what it held before (F29).
  #rollBack(bytes) {
    for (const [key, held] of this.#undo) {
      if (held === undefined) this.#values.delete(key);
      else this.#values.set(key, held);
    }
    this.#bytes = bytes;
  }

  #journal(key) {
    if (this.#undo !== null && !this.#undo.has(key)) this.#undo.set(key, this.#values.get(key));
  }

  set alarmHandler(present) {
    this.#handler = present;
  }

  /** The host changed the alarm: it cleared it to run it, or set a retry. */
  alarmChanged(at) {
    this.#alarm = at;
  }

  async #setAlarm(when) {
    this.#open();
    if (when !== null && this.#handler === false) {
      throw new TypeError(
        "this durable worker has no alarm() method, so an alarm set on it could never run",
      );
    }
    const at = when === null ? null : whenMs(when);
    await this.#link("alarm-set", { at });
    this.#alarm = at;
  }

  // The ceilings are checked here, where the value is encoded, so a value that
  // is too large is refused at the `set` as it is on the host.
  #write(key, value) {
    const bytes = encode(value, `state.set(${JSON.stringify(key)})`, config.valueLimit);
    const held = this.#values.get(key);
    if (held && same(held.encoded, bytes)) {
      held.value = value;
      held.decoded = true;
      return;
    }
    const next = this.#bytes - (held?.bytes ?? 0) + bytes.byteLength;
    if (next > config.stateLimit) {
      fail(
        DurableErrorCode.StateTooLarge,
        `this worker's state would be ${next} bytes, over the ${config.stateLimit}-byte ` +
          "limit — state this size belongs in a database of its own",
      );
    }
    this.#journal(key);
    this.#bytes = next;
    this.#values.set(key, { value, decoded: true, bytes: bytes.byteLength, encoded: bytes });
    this.#puts.set(key, bytes);
    this.#dels.delete(key);
  }

  #remove(key) {
    const held = this.#values.get(key);
    this.#journal(key);
    if (held) this.#bytes -= held.bytes;
    this.#values.delete(key);
    this.#puts.delete(key);
    this.#dels.add(key);
  }

  // Writes made in one turn cross as one message, and the promise every one of
  // them returns resolves when the host has committed that message.
  #schedule() {
    this.#outgoing ??= handled(Promise.resolve().then(() => this.#send()));
    return this.#outgoing;
  }

  #send() {
    this.#outgoing = null;
    if (this.#puts.size === 0 && this.#dels.size === 0) return undefined;
    const puts = [...this.#puts];
    const dels = [...this.#dels];
    this.#puts.clear();
    this.#dels.clear();
    const sent = handled(this.#link("write", { puts, dels }));
    this.#inflight.add(sent);
    const done = () => this.#inflight.delete(sent);
    sent.then(done, done);
    return sent;
  }

  async close() {
    await this.sync();
    this.#closed = true;
  }
}

/** A collection as its shard sees it: every operation runs on the host. */
class ShardCollection {
  #link;
  #name;
  #fields;

  constructor(link, name, fields) {
    this.#link = link;
    this.#name = name;
    this.#fields = fields;
  }

  get name() {
    return this.#name;
  }

  insert(doc) {
    return this.#op("insert", [doc]);
  }

  insertMany(docs) {
    return this.#op("insertMany", [[...docs]]);
  }

  get(id) {
    return this.#op("get", [id]);
  }

  async update(id, patch) {
    if (typeof patch !== "function") return this.#op("update", [id, patch]);
    // A function cannot cross, so it runs here, between a read and a write
    // that nothing can come between: the mailbox runs one call at a time.
    const current = await this.get(id);
    if (current === undefined) return undefined;
    const next = await patch(current);
    if (next === undefined || next === null) return undefined;
    next.id = current.id ?? text(id);
    await this.insert(next);
    return next;
  }

  delete(id) {
    return this.#op("delete", [id]);
  }

  deleteWhere(where) {
    return this.#op("deleteWhere", [where]);
  }

  find(where = {}, options = {}) {
    return new Query(null, null, this.#name, this.#fields, where, options, (terminal, spec) =>
      this.#link("collection", { name: this.#name, op: "find", terminal, spec }),
    );
  }

  count(where = {}, options = {}) {
    return this.find(where, options).count();
  }

  #op(op, args) {
    return this.#link("collection", { name: this.#name, op, args });
  }
}

async function onHostMessage(message) {
  const kind = message[TAG];
  if (kind === "reply") {
    const waiter = toHost.waiting.get(message.seq);
    if (waiter === undefined) return;
    toHost.waiting.delete(message.seq);
    if (message.error) waiter.reject(rebuild(message.error));
    else waiter.resolve(message.result);
    return;
  }
  if (kind === "ping") {
    globalThis.postMessage({ [TAG]: "pong", n: message.n });
    return;
  }
  if (kind === "alarm-sync") {
    residents.get(message.key)?.state.alarmChanged(message.at);
    return;
  }
  let result;
  let failure = null;
  try {
    result = await shardSide(message);
  } catch (e) {
    failure = describeError(e);
  }
  reply(globalThis, message.seq, result, failure);
}

function resident(key) {
  const held = residents.get(key);
  if (held === undefined) fail(DurableErrorCode.Shutdown, "this durable worker is not open here");
  return held;
}

async function shardSide(message) {
  switch (message[TAG]) {
    case "hello":
      config = { ...config, ...message.limits, module: message.module };
      await registerExports(message.module);
      return true;
    case "open":
      return openHere(message);
    case "call": {
      const held = resident(message.key);
      const fn = held.instance[message.method];
      if (typeof fn !== "function" || LIFECYCLE.has(message.method)) {
        throw new TypeError(`${describe(held.cls, held.id)} has no method ${String(message.method)}()`);
      }
      // Under the chain it was sent: a `Worker` starts with an empty context,
      // and a call this one makes has to know where it came from (D130).
      const result = await callers.run(message.chain ?? [held.key], () =>
        fn.apply(held.instance, reviveInShard(held, message.args)),
      );
      held.offered.clear();
      // Sent ahead of the answer, not waited for: the host's gate waits, so
      // the next call on this worker can start while this one commits.
      held.state.send();
      return result;
    }
    case "alarm": {
      const held = resident(message.key);
      // Cleared on the host before it asked, which is how a handler that sets
      // the next time repeats.
      held.state.alarmChanged(null);
      await callers.run(message.chain ?? [held.key], () => held.instance.alarm());
      held.state.send();
      return null;
    }
    case "socket": {
      const held = resident(message.key);
      const mirror = shardMirror(held, message.id, message.tags);
      mirror.accepted = true;
      mirror.autoAt = message.autoAt;
      try {
        await callers.run(message.chain ?? [held.key], () =>
          runSocketHandler(held.instance, message.kind, mirror.handle, message.payload),
        );
      } finally {
        if (message.kind === "close") held.sockets.delete(message.id);
      }
      held.state.send();
      return null;
    }
    case "close": {
      const held = residents.get(message.key);
      if (held === undefined) return null;
      held.controller.abort(
        new DurableError(`durable worker ${message.reason}`, DurableErrorCode.Shutdown),
      );
      try {
        if (typeof held.instance.stop === "function") await held.instance.stop(message.reason);
        await held.state.close();
      } finally {
        residents.delete(message.key);
      }
      return null;
    }
    default:
      throw new TypeError(`unknown durable message ${JSON.stringify(message[TAG])}`);
  }
}


// A shard's view of its workers' sockets (D133). The sockets are the host's; a
// handle here is a proxy whose sends, closes and attachments are messages to
// it, sent after the worker's pending writes so the host's gate sees them. The
// tags and attachments are mirrored here so that `getWebSockets()` and
// `deserializeAttachment()` stay synchronous, as they are unsharded.
class ShardSocket {
  #id;
  #key;
  constructor(id, key) {
    this.#id = id;
    this.#key = key;
  }
  get socketId() {
    return this.#id;
  }
  get protocol() {
    return "";
  }
  #op(op, detail) {
    residents.get(this.#key)?.state.send();
    handled(ask({ [TAG]: "ws-op", key: this.#key, op, id: this.#id, ...detail }));
  }
  send(data) {
    this.#op("send", { data });
  }
  close(code, reason) {
    this.#op("close", { code, reason });
  }
  serializeAttachment(value) {
    const bytes = encodeAttachment(value);
    const mirror = residents.get(this.#key)?.sockets.get(this.#id);
    if (mirror) mirror.attachment = bytes;
    this.#op("attach", { bytes });
  }
  deserializeAttachment() {
    const bytes = residents.get(this.#key)?.sockets.get(this.#id)?.attachment;
    return bytes ? decode(bytes, CODEC_STRUCTURED_CLONE, "attachment") : null;
  }
}

Object.defineProperty(ShardSocket.prototype, Symbol.toStringTag, { value: "DurableSocket" });

/** The mirror entry for socket `id` of `held`, and its one handle. */
function shardMirror(held, id, tags = [], attachment = null) {
  let mirror = held.sockets.get(id);
  if (mirror === undefined) {
    mirror = { tags, attachment, autoAt: null, handle: new ShardSocket(id, held.key), accepted: false };
    held.sockets.set(id, mirror);
  }
  return mirror;
}

// Tokens in a call's arguments become handles, known to the mirror but not
// accepted until the worker says so.
function reviveInShard(held, args) {
  return args.map((a) => {
    if (!isToken(a)) return a;
    const id = a[SOCKET];
    const offered = held.offered.get(id) ?? new ShardSocket(id, held.key);
    held.offered.set(id, offered);
    return held.sockets.get(id)?.handle ?? offered;
  });
}

function shardSocketContext(key) {
  const held = () => residents.get(key);
  const owned = (ws) => {
    const mirror = held()?.sockets.get(ws?.socketId);
    if (!mirror?.accepted) throw new TypeError("that WebSocket has not been accepted by this durable worker");
    return mirror;
  };
  return {
    acceptWebSocket(ws, tags = []) {
      if (!(ws instanceof ShardSocket)) {
        throw new TypeError("acceptWebSocket(ws): pass a WebSocket this call was handed");
      }
      const checked = checkTags(tags);
      const h = held();
      const mirror = shardMirror(h, ws.socketId);
      mirror.tags = checked;
      mirror.accepted = true;
      mirror.handle = h.offered.get(ws.socketId) ?? mirror.handle;
      h.offered.delete(ws.socketId);
      // The host takes it before this call's answer arrives: one ordered channel.
      handled(ask({ [TAG]: "ws-op", key, op: "accept", id: ws.socketId, tags: checked }));
    },
    getWebSockets(tag) {
      const out = [];
      for (const mirror of held()?.sockets.values() ?? []) {
        if (mirror.accepted && (tag === undefined || mirror.tags.includes(tag))) out.push(mirror.handle);
      }
      return out;
    },
    getTags(ws) {
      return [...owned(ws).tags];
    },
    setWebSocketAutoResponse(pair) {
      const checked = checkAutoResponse(pair);
      held().auto = checked;
      handled(ask({ [TAG]: "ws-op", key, op: "auto", pair: checked }));
    },
    getWebSocketAutoResponse() {
      const pair = held()?.auto;
      return pair ? { ...pair } : null;
    },
    getWebSocketAutoResponseTimestamp(ws) {
      return owned(ws).autoAt;
    },
  };
}

async function openHere({ key, name, id, alarm, state: entries, sockets = [], auto = null }) {
  const cls = names.get(name);
  if (cls === undefined) {
    throw new TypeError(
      `${config.module} does not export a durable worker class stored as ${JSON.stringify(name)} ` +
        "— a shard runs only the classes that module exports",
    );
  }
  const state = new ShardState(key, { entries, alarm, collections: schemaOf(cls) });
  const controller = new AbortController();
  const ctx = Object.freeze({ id, name, signal: controller.signal, ...shardSocketContext(key) });
  materializing = { id, state, ctx };
  let instance;
  try {
    instance = new cls();
  } finally {
    materializing = null;
  }
  state.alarmHandler = typeof instance.alarm === "function";
  // Its sockets, as the host holds them: a worker woken from hibernation finds
  // the ones it accepted before, with their tags and attachments.
  const held = { key, cls, id, instance, state, controller, sockets: new Map(), offered: new Map(), auto };
  for (const socket of sockets) {
    const mirror = shardMirror(held, socket.id, socket.tags, socket.attachment);
    mirror.accepted = true;
    mirror.autoAt = socket.autoAt;
  }
  residents.set(key, held);
  try {
    if (typeof instance.start === "function") await callers.run([key], () => instance.start());
    await state.sync();
  } catch (e) {
    residents.delete(key);
    throw e;
  }
  return { alarm: typeof instance.alarm === "function" };
}

if (inShard) {
  globalThis.addEventListener("message", (event) => {
    const message = event.data;
    if (message === null || typeof message !== "object" || !(TAG in message)) return;
    void onHostMessage(message);
  });
  globalThis.postMessage({ [TAG]: "ready" });
}

// ---------------------------------------------------------------------------
// Alarms
// ---------------------------------------------------------------------------

// A process that wants to run alarms says so. There is no hidden timer that
// starts itself, for the reason eviction has none: a timer is a claim on the
// process staying alive, and a script that set an alarm for tomorrow would
// otherwise not exit until tomorrow. A server calls this once; a script that
// only *sets* alarms never has to.
let scheduler = null;

/**
 * Starts servicing alarms: due workers are woken and their `alarm()` runs.
 *
 * `classes` is the list of durable-worker classes **this process can run**, and
 * it is required. A class is not something the runtime can discover — importing
 * a module that defines one proves nothing about whether this deployment is the
 * one meant to service it — and a scheduler that quietly serviced only the
 * classes something had happened to address would fire an alarm on a busy
 * process and not on an idle one. Anything scheduled for a class not listed
 * here is left exactly as it is, for the process that does list it.
 *
 * While it is running the process stays alive, which is the point — a service
 * that has work scheduled has a reason to be up. `stop()` gives that up and
 * resolves once the sweep in flight has finished.
 *
 * `onError` hears about an alarm that failed for the last time, and about a
 * worker that could not be opened. Without one, both go to `console.error`,
 * because a scheduled job failing silently is how a queue loses work.
 */
function startAlarms({ classes, onError, batch = 32 } = {}) {
  if (inShard) {
    throw new TypeError(
      "startAlarms() runs on the agent that holds the durable directory, not inside a shard",
    );
  }
  if (!Array.isArray(classes) || classes.length === 0) {
    throw new TypeError(
      "startAlarms({ classes }): name the durable worker classes this process runs alarms for, " +
        "e.g. startAlarms({ classes: [Cart] })",
    );
  }
  if (onError !== undefined && typeof onError !== "function") {
    throw new TypeError("startAlarms({ onError }): onError must be a function");
  }
  const named = classes.map((cls) => {
    if (typeof cls !== "function" || !Object.prototype.isPrototypeOf.call(DurableWorker, cls)) {
      throw new TypeError("startAlarms({ classes }): each entry must be a DurableWorker subclass");
    }
    return storageName(cls);
  });
  if (scheduler) {
    // Returning the running one would quietly ignore the classes this call
    // named, which is a scheduler that does not do what its caller asked.
    throw new TypeError(
      "alarms are already being serviced in this process — stop that scheduler before " +
        "starting another, or name every class in one call",
    );
  }
  const state = {
    timer: null,
    stopped: false,
    running: null,
    again: false,
    onError,
    names: named,
    batch: positive(batch, "batch"),
  };
  state.handle = Object.freeze({
    /** Stops servicing alarms. Resolves when the sweep in flight has finished. */
    async stop() {
      state.stopped = true;
      clearTimeout(state.timer);
      state.timer = null;
      if (scheduler === state) scheduler = null;
      await state.running;
    },
    /** Whether it is still running. */
    get running() {
      return !state.stopped;
    },
  });
  scheduler = state;
  tick(state);
  return state.handle;
}

// Called whenever an alarm is written, so one set for *sooner* than the timer
// that is already waiting does not have to wait for it.
function wakeScheduler() {
  const state = scheduler;
  if (!state || state.stopped) return;
  if (state.running) {
    state.again = true;
    return;
  }
  clearTimeout(state.timer);
  state.timer = null;
  tick(state);
}

function tick(state) {
  if (state.stopped || state.running) return;
  state.running = (async () => {
    let delay = config.alarmPoll;
    try {
      await fireDue(state);
      const next = await nextAlarm(state);
      if (next !== null) delay = Math.min(delay, Math.max(0, next - Date.now()));
    } catch (e) {
      report(state, e, "the alarm scheduler failed");
    }
    return delay;
  })();
  state.running.then((delay) => {
    state.running = null;
    if (state.stopped) return;
    if (state.again) {
      state.again = false;
      tick(state);
      return;
    }
    state.timer = setTimeout(() => tick(state), delay);
  });
}

// The `class IN (…)` on both queries is what keeps a class this process does
// not run out of its way entirely: not fetched, not skipped in a loop, and —
// since such a row is overdue for ever — never the reason the scheduler wakes
// up again immediately.
const placeholders = (names) => names.map(() => "?").join(", ");

async function nextAlarm(state) {
  const db = await registryDb();
  const row = await onCatalog(() =>
    one(
      db,
      `SELECT MIN(next_alarm) AS at FROM worker
       WHERE next_alarm IS NOT NULL AND class IN (${placeholders(state.names)})`,
      state.names,
    ),
  );
  return row?.at ?? null;
}

async function fireDue(state) {
  const db = await registryDb();
  const rows = await onCatalog(async () =>
    (
      await db.query(
        `SELECT class, id FROM worker
         WHERE next_alarm IS NOT NULL AND next_alarm <= ? AND class IN (${placeholders(state.names)})
         ORDER BY next_alarm LIMIT ?`,
        [Date.now(), ...state.names, state.batch],
      )
    ).toArray(),
  );
  for (const row of rows) {
    if (state.stopped) break;
    const due = row.toObject();
    await fire(state, names.get(due.class), due.id);
  }
}

// One worker's alarm, run through its mailbox — so it cannot interleave with a
// call, and its writes are gated exactly as a call's are.
async function fire(state, cls, id) {
  let worker;
  try {
    worker = await materialize(cls, id);
  } catch (e) {
    report(state, e, `could not open ${describe(cls, id)} for its alarm`, {
      name: storageName(cls),
      id,
      gaveUp: false,
    });
    return;
  }
  try {
    await run(state, worker);
  } catch (e) {
    // A worker that was closing when its turn came has not been touched: the
    // alarm is still set and still due, and the next sweep opens it afresh.
    if (e?.code === DurableErrorCode.Shutdown && !shuttingDown) return;
    report(state, e, `the alarm on ${describe(cls, id)} could not be run`, {
      name: storageName(cls),
      id,
      gaveUp: false,
    });
  }
}

function run(state, worker) {
  return worker.alarmTurn(async (invokeAlarm) => {
    const at = worker.state.alarm.get();
    if (at === null || at.getTime() > Date.now()) {
      // The catalog said due and the worker's own file disagrees. The file is
      // the truth — this is the crash window the two-step write leaves — so the
      // index is corrected and nothing runs.
      await indexAlarm(storageName(worker.cls), worker.id, at === null ? null : at.getTime(), false);
      return;
    }
    // Cleared for the handler, so an `alarm()` that sets the next one is the
    // natural way to repeat, and a handler that sets nothing is not woken again.
    // But only in memory: the alarm stays on disk until the handler is done, so
    // a crash in the middle runs it again after a restart. A failure puts one
    // back; success, or giving up, removes it — unless the handler already
    // decided what the alarm should be.
    worker.state.suspendAlarm();
    const settle = async () => {
      if (!worker.state.alarmTouched) await worker.state.alarm.delete();
    };
    try {
      await invokeAlarm();
      if (worker.state.alarmAttempt !== 0) await worker.state.setAlarmAttempt(0);
      await settle();
    } catch (e) {
      const attempt = worker.state.alarmAttempt + 1;
      if (attempt > config.alarmRetries) {
        await worker.state.setAlarmAttempt(0);
        await settle();
        report(
          state,
          e,
          `the alarm on ${describe(worker.cls, worker.id)} failed ${attempt} times and was given up on`,
          { name: storageName(worker.cls), id: worker.id, gaveUp: true },
        );
        return;
      }
      await worker.state.setAlarmAttempt(attempt);
      // Unless the handler scheduled the next one itself on its way out, in
      // which case that is the time it asked for and a retry would overwrite it.
      if (worker.state.alarm.get() === null) {
        await worker.state.alarm.set(Date.now() + backoff(attempt));
        worker.alarmChanged();
      }
    }
  });
}

// 1s, 2s, 4s … capped at five minutes. Deliberately not configurable: the
// number of retries is the interesting knob, and a schedule with two of them is
// two things to explain.
const backoff = (attempt) => Math.min(1000 * 2 ** (attempt - 1), 300_000);

// `worker` says which one, when there is one — `{ name, id, gaveUp }`, where
// `gaveUp` means the alarm is gone for good rather than waiting for another
// sweep. The context is a sentence for a person; a handler that has to act —
// mark an order failed, page someone about one tenant — needs this as data
// (D81, amended).
function report(state, error, context, worker = null) {
  if (state.onError) {
    try {
      state.onError(error, context, worker);
      return;
    } catch {
      // An `onError` that throws is not a reason to lose the failure it was
      // told about.
    }
  }
  console.error(`${context}:`, error);
}

// ---------------------------------------------------------------------------
// Shutdown
// ---------------------------------------------------------------------------

/**
 * Closes every live worker — flushing what they wrote, running their `stop()` —
 * and gives up this process's lock on the directory.
 *
 * A durable worker's results are gated on their writes, so an abrupt exit loses
 * nothing that was acknowledged; this is how a process *asks* to stop rather
 * than being stopped, which is what gives `stop()` a chance to run at all.
 */
async function shutdown() {
  shuttingDown = true;
  try {
    await scheduler?.handle.stop();
    if (shards) {
      shards.stopping = true;
      await shards.ready?.catch(() => {});
    }
    // One at a time, not `Promise.all`: closing a database checkpoints its WAL,
    // and the engine has been seen to panic when many do so at once.
    for (const worker of [...live.values()]) await evict(worker, "shutdown");
    // And the ones already on their way out, whose files this process still
    // holds: the directory is not given up until they are.
    await Promise.all(closing.values());
    for (const owner of [...ownedSockets.keys()]) closeOwned(owner, "shutdown");
    if (registry) await registry.db.close();
    for (const shard of shards?.workers ?? []) {
      if (shard === null) continue;
      shard.dead = true;
      shard.worker.terminate();
    }
    stopWatching();
  } finally {
    registry = null;
    registryOpening = null;
    catalogDb = null;
    shards = null;
    shuttingDown = false;
    started = false;
  }
}

export { DurableWorker, configure, startAlarms, shutdown, DurableError, DurableErrorCode };
// The default export is at the end of isolate.js, which is appended to this
// file to make the module: an object literal here would read `Isolate` before
// its class declaration had run.
