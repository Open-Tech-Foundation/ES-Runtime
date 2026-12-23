// runtime:queue — tasks that run later, in a process of their own (DECISIONS
// D305).
//
//     // tasks.js — what runs
//     import { defineTask } from "runtime:queue";
//     export const receipt = defineTask("receipt", { retries: 5 }, async ({ orderId }, { id }) => { … });
//
//     // queue.js — the queue's process
//     import { TaskQueue, sqlite } from "runtime:queue";
//     await TaskQueue.serve({
//       store: sqlite("./queue.db"),
//       module: new URL("./tasks.js", import.meta.url),
//       path: "/run/shop/queue.sock",
//     });
//
//     // an application
//     const queue = await TaskQueue.connect({ path: "/run/shop/queue.sock" });
//     await queue.add("receipt", { orderId });
//
// The parts, in the order they appear: values that cross a boundary and their
// checks; the SQLite store; the core, which decides; the workers, which run;
// the socket, both ends; and `TaskQueue`, the surface over either.
//
// The one rule everything follows: **memory never says more than the disk.** An
// add is answered, a task is handed to a worker and an outcome is forgotten
// only once the transaction that records it has committed.
//
// `runtime:db`, `runtime:net` and `runtime:fs` are imported when a queue is
// served or connected to. Every worker imports this module for `defineTask`,
// and would otherwise compile all three to use none of them.
//
// **Capabilities.** None of its own: files for the store, `workers` and
// `imports` for the handlers, and a socket grant for each end of the path.

const TAG = "__queue";
const WORKER_NAME = "queue-worker-";
const PROTOCOL = 1;
const FORMAT = 1;

const PAYLOAD_LIMIT = 128 * 1024;
const BULK_TASKS = 1000;
const BULK_BYTES = 4 * 1024 * 1024;
const LINE_LIMIT = BULK_BYTES + 1024 * 1024;
const NAME_LIMIT = 200;
const KEY_LIMIT = 500;
// Adds in one transaction, and adds waiting for one before a socket is no
// longer read from.
const BATCH = 2000;
const BACKLOG = 20_000;
// Waiting tasks held in memory per task name, and the payload kept with each;
// a larger one is read when its task starts.
const WINDOW = 10_000;
const RESIDENT_PAYLOAD = 2048;
// How long a handler has, once told to stop, before its worker is ended.
const ABORT_GRACE = 5000;
const WORKER_STARTUP = 30_000;
// No sleep is longer, so a clock that moves is noticed.
const LONGEST_SLEEP = 60_000;
const PURGE_EVERY = 3_600_000;
// Replies a client has not read before it is disconnected, and before events
// to it are dropped.
const UNREAD_LIMIT = 16 * 1024 * 1024;
const UNREAD_EVENTS = 1024 * 1024;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

const QueueErrorCode = Object.freeze({
  /// No task of that name is defined by the queue's module.
  UnknownTask: "ERR_QUEUE_UNKNOWN_TASK",
  /// A payload over 128 KiB, or an `addMany()` over its limits.
  PayloadTooLarge: "ERR_QUEUE_PAYLOAD_TOO_LARGE",
  /// The queue holds `maxTasks` unfinished tasks.
  Full: "ERR_QUEUE_FULL",
  /// Another process has the queue's file open.
  Locked: "ERR_QUEUE_LOCKED",
  /// The file was written by a newer runtime.
  Format: "ERR_QUEUE_FORMAT",
  /// The queue could not write to its file. Nothing was saved.
  Storage: "ERR_QUEUE_STORAGE",
  /// The queue's process could not be reached. Nothing was sent.
  Unavailable: "ERR_QUEUE_UNAVAILABLE",
  /// The connection ended before the answer: the task may have been saved.
  ConnectionLost: "ERR_QUEUE_CONNECTION_LOST",
  /// The queue is stopping, or the client was closed. Nothing was saved.
  Stopped: "ERR_QUEUE_STOPPED",
  /// `retry()` of a task whose key another unfinished task has taken since.
  KeyInUse: "ERR_QUEUE_KEY_IN_USE",
  /// The two ends of the socket do not speak the same protocol.
  Protocol: "ERR_QUEUE_PROTOCOL",
  /// A handler was still running at its timeout.
  Timeout: "ERR_QUEUE_TIMEOUT",
  /// The task was cancelled: the reason of its handler's `signal`.
  Cancelled: "ERR_QUEUE_CANCELLED",
  /// The worker running the task ended.
  WorkerLost: "ERR_QUEUE_WORKER_LOST",
  /// The queue's process ended while the task was running.
  Interrupted: "ERR_QUEUE_INTERRUPTED",
});

class QueueError extends Error {
  constructor(message, code, options) {
    super(message, options);
    this.name = "QueueError";
    this.code = code;
  }
}

/** Thrown by a handler for a failure another try cannot fix. */
class PermanentError extends Error {
  constructor(message, options) {
    super(message, options);
    this.name = "PermanentError";
  }
}

const clip = (text, limit) => (text.length > limit ? `${text.slice(0, limit)}…` : text);

// Errors cross to another agent, a file and a socket as data. The stack goes
// only as far as `onError`.
function describeError(e) {
  if (e === null || typeof e !== "object") return { name: "Error", message: clip(String(e), 2000) };
  return {
    name: clip(String(e.name ?? "Error"), 200),
    message: clip(String(e.message ?? e), 2000),
    ...(typeof e.code === "string" ? { code: clip(e.code, 200) } : {}),
  };
}

function rebuildError(shape) {
  if (shape.name === "QueueError") return new QueueError(shape.message, shape.code);
  const Class = { TypeError, RangeError }[shape.name] ?? Error;
  const error = new Class(shape.message);
  if (error.name !== shape.name) error.name = shape.name;
  if (shape.code !== undefined) error.code = shape.code;
  if (shape.stack !== undefined) error.stack = shape.stack;
  return error;
}

// ---------------------------------------------------------------------------
// Values and their checks
// ---------------------------------------------------------------------------

const UNITS = { ms: 1, s: 1000, m: 60_000, h: 3_600_000, d: 86_400_000 };

/** A duration: milliseconds, or a string such as "500ms", "30s", "5m", "30d". */
function duration(value, what, { zero = false } = {}) {
  let ms = value;
  if (typeof value === "string") {
    const parts = /^(\d+(?:\.\d+)?)(ms|s|m|h|d)$/.exec(value);
    ms = parts === null ? NaN : Number(parts[1]) * UNITS[parts[2]];
  }
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms < 0 || (ms === 0 && !zero)) {
    throw new TypeError(`${what}: expected a duration in milliseconds, or a string such as "30s", "5m" or "1d"`);
  }
  return Math.round(ms);
}

function whole(value, what, min, max = Number.MAX_SAFE_INTEGER) {
  if (!Number.isSafeInteger(value) || value < min || value > max) {
    const range = max === Number.MAX_SAFE_INTEGER ? `of at least ${min}` : `from ${min} to ${max}`;
    throw new TypeError(`${what}: expected a whole number ${range}`);
  }
  return value;
}

function options(value, known, what) {
  if (value === null || typeof value !== "object") throw new TypeError(`${what}: expected an object`);
  for (const key of Object.keys(value)) {
    if (!known.includes(key)) {
      throw new TypeError(`${what}: unknown option "${key}" — expected one of: ${known.join(", ")}`);
    }
  }
  return value;
}

function text(value, what, limit) {
  if (typeof value !== "string" || value === "" || value.length > limit) {
    throw new TypeError(`${what}: expected a string of 1 to ${limit} characters`);
  }
  return value;
}

// What JSON would change is refused, so a handler receives what was added.
function checkJson(value, at, depth) {
  if (value === null || typeof value === "string" || typeof value === "boolean") return;
  const no = (what) => {
    throw new TypeError(`payload${at} is ${what}, which JSON cannot carry — convert it first`);
  };
  if (typeof value === "number") return Number.isFinite(value) ? undefined : no(String(value));
  if (typeof value !== "object") no(typeof value === "undefined" ? "undefined" : `a ${typeof value}`);
  if (depth > 100) throw new TypeError("payload is nested more than 100 deep, or holds itself");
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) checkJson(value[i], `${at}[${i}]`, depth + 1);
    return;
  }
  const proto = Object.getPrototypeOf(value);
  if (proto !== null && Object.getPrototypeOf(proto) !== null) no(`a ${value.constructor?.name ?? "class instance"}`);
  if (typeof value.toJSON === "function") no("an object with a toJSON() method");
  for (const [key, inner] of Object.entries(value)) {
    // An absent property and an undefined one read the same.
    if (inner !== undefined) checkJson(inner, `${at}.${key}`, depth + 1);
  }
}

const utf8 = new TextEncoder();
const byteLength = (string) => (string.length * 3 <= PAYLOAD_LIMIT ? string.length : utf8.encode(string).byteLength);

const ADD_OPTIONS = ["delay", "runAt", "priority", "key", "keepKey"];

// `add(name, payload, options)` as the request that crosses the socket.
function addRequest(task, payload, given = {}) {
  const name = typeof task === "object" && task !== null ? task.name : task;
  text(name, "add(task)", NAME_LIMIT);
  options(given, ADD_OPTIONS, "add(options)");
  const value = payload === undefined ? null : payload;
  checkJson(value, "", 0);
  const request = { name, payload: JSON.stringify(value) };
  if (given.delay !== undefined && given.runAt !== undefined) {
    throw new TypeError("add(options): give delay or runAt, not both");
  }
  if (given.delay !== undefined) request.delay = duration(given.delay, "delay", { zero: true });
  if (given.runAt !== undefined) {
    const at = given.runAt?.epochMilliseconds ?? Number(given.runAt);
    if (typeof given.runAt === "string" || !Number.isFinite(at)) {
      throw new TypeError("runAt: expected a Date, a Temporal.Instant or milliseconds since the epoch");
    }
    request.runAt = Math.round(at);
  }
  if (given.priority !== undefined) request.priority = given.priority;
  if (given.key !== undefined) request.key = given.key;
  if (given.keepKey !== undefined) request.keepKey = duration(given.keepKey, "keepKey");
  return checkRequest(request);
}

// The same request as the core takes it. Run at both ends: a socket is only as
// good as whoever holds the other side.
function checkRequest(r) {
  if (r === null || typeof r !== "object") throw new TypeError("a task must be an object");
  text(r.name, "task", NAME_LIMIT);
  if (typeof r.payload !== "string") throw new TypeError("payload: expected JSON text");
  if (byteLength(r.payload) > PAYLOAD_LIMIT) {
    throw new QueueError(
      `the payload of "${r.name}" is over ${PAYLOAD_LIMIT} bytes — store the data and add its id`,
      QueueErrorCode.PayloadTooLarge,
    );
  }
  if (r.delay !== undefined) whole(r.delay, "delay", 0);
  if (r.runAt !== undefined) whole(r.runAt, "runAt", -8.64e15, 8.64e15);
  if (r.priority !== undefined) whole(r.priority, "priority", -1000, 1000);
  if (r.key !== undefined) text(r.key, "key", KEY_LIMIT);
  if (r.keepKey !== undefined) {
    whole(r.keepKey, "keepKey", 1);
    if (r.key === undefined) throw new TypeError("keepKey: there is no key to keep");
  }
  return r;
}

function checkBulk(requests) {
  if (!Array.isArray(requests)) throw new TypeError("addMany(tasks): expected an array");
  let bytes = 0;
  for (const r of requests) bytes += checkRequest(r).payload.length;
  if (requests.length > BULK_TASKS || bytes > BULK_BYTES) {
    throw new QueueError(
      `addMany() takes up to ${BULK_TASKS} tasks and ${BULK_BYTES} bytes of payload at once`,
      QueueErrorCode.PayloadTooLarge,
    );
  }
  return requests;
}

// ---------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------

const definitions = new Map();

const TASK_OPTIONS = ["retries", "backoff", "timeout", "concurrency", "rate"];

/**
 * Names a handler, and how it is run. The queue's `module` calls this once for
 * each task; the value it returns names the task to `add()`.
 */
function defineTask(name, given, handler) {
  if (typeof given === "function" && handler === undefined) {
    handler = given;
    given = {};
  }
  text(name, "defineTask(name)", NAME_LIMIT);
  if (typeof handler !== "function") throw new TypeError(`defineTask("${name}"): expected a handler function`);
  if (definitions.has(name)) throw new TypeError(`defineTask("${name}"): that task is already defined`);
  options(given, TASK_OPTIONS, `defineTask("${name}")`);
  const backoff = options(given.backoff ?? {}, ["delay", "max"], "backoff");
  const rate = given.rate === undefined ? null : options(given.rate, ["max", "per"], "rate");
  const settings = Object.freeze({
    retries: whole(given.retries ?? 3, "retries", 0, 1000),
    backoffDelay: duration(backoff.delay ?? 1000, "backoff.delay", { zero: true }),
    backoffMax: duration(backoff.max ?? 3_600_000, "backoff.max", { zero: true }),
    timeout: duration(given.timeout ?? 300_000, "timeout"),
    concurrency: given.concurrency === undefined ? null : whole(given.concurrency, "concurrency", 1),
    rate: rate && { max: whole(rate.max, "rate.max", 1), per: duration(rate.per, "rate.per") },
  });
  definitions.set(name, { handler, settings });
  return Object.freeze({ name });
}

// ---------------------------------------------------------------------------
// The SQLite store
// ---------------------------------------------------------------------------
//
// What the core needs of a store, and all it knows of one:
//
//     open()                → { format, prefix, meta: Map }
//     running(), counts()   → the rows a dead process left, and totals
//     waiting(name, now, n) → due tasks of one name, in the order they start
//     later(at, id, n)      → tasks after a point in time, soonest first
//     payloads(ids), keys(names), get(id), failed(before, n)
//     commit(batch)         → everything in `batch`, or nothing
//     purge(…), close()

const WAITING = 0;
const RUNNING = 1;
const FAILED = 2;

// Each index is partial: a task that starts as it is added is never in one.
const SCHEMA = [
  `CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)`,
  `CREATE TABLE task (
     id        INTEGER PRIMARY KEY,
     name      TEXT NOT NULL,
     payload   TEXT NOT NULL,
     state     INTEGER NOT NULL,
     priority  INTEGER NOT NULL,
     run_at    INTEGER NOT NULL,
     attempts  INTEGER NOT NULL,
     added_at  INTEGER NOT NULL,
     key       TEXT,
     keep_key  INTEGER,
     failed_at INTEGER,
     error     TEXT
   )`,
  `CREATE INDEX task_waiting ON task (name, priority DESC, run_at, id) WHERE state = 0`,
  `CREATE INDEX task_later ON task (run_at, id) WHERE state = 0`,
  `CREATE INDEX task_failed ON task (failed_at, id) WHERE state = 2`,
  // A key belongs to an unfinished task (\`until\` is null), or is remembered
  // until a time after that task succeeded.
  `CREATE TABLE used_key (key TEXT PRIMARY KEY, id INTEGER NOT NULL, until INTEGER)`,
  `CREATE INDEX used_key_until ON used_key (until) WHERE until IS NOT NULL`,
];

const COLUMNS = "id, name, state, priority, run_at, attempts, added_at, key, keep_key, failed_at, error";
// A small payload comes with its row, a large one when its task starts.
const WITH_PAYLOAD = `${COLUMNS}, CASE WHEN length(payload) <= ${RESIDENT_PAYLOAD} THEN payload END AS payload`;

class SqliteStore {
  #path;
  #db = null;
  // A connection is one conversation: two statements at once are an error at
  // best (D80), so everything takes its turn.
  #turn = Promise.resolve();

  constructor(path) {
    this.#path = path;
  }

  #run(work) {
    const result = this.#turn.then(work);
    this.#turn = result.catch(() => {});
    return result;
  }

  #all(sql, params) {
    return this.#run(async () => (await (await this.#db.query(sql, params)).toArray()).map((row) => row.toObject()));
  }

  async open() {
    const { connect, sqlite: driver } = await import("runtime:db");
    try {
      this.#db = await connect(`sqlite:${this.#path}`, { driver });
    } catch (e) {
      // The engine has no code for this (see runtime:workers' openOwned).
      if (!/lock/i.test(e?.message ?? "")) throw e;
      throw new QueueError(
        `another process has the queue's file ${this.#path} open — one process serves a queue at a time`,
        QueueErrorCode.Locked,
        { cause: e },
      );
    }
    const tables = await this.#all("SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'meta'");
    if (tables.length === 0) {
      // The random part of every id this file gives out.
      const prefix = [...crypto.getRandomValues(new Uint8Array(6))].map((b) => b.toString(16).padStart(2, "0")).join("");
      await this.#run(() =>
        this.#db.transaction(async (tx) => {
          for (const statement of SCHEMA) await tx.execute(statement);
          await tx.execute("INSERT INTO meta (key, value) VALUES ('format', ?), ('prefix', ?)", [String(FORMAT), prefix]);
        }),
      );
    }
    const meta = new Map((await this.#all("SELECT key, value FROM meta")).map((r) => [r.key, r.value]));
    if (Number(meta.get("format")) !== FORMAT) {
      throw new QueueError(
        `the queue's file ${this.#path} is in format ${meta.get("format")}, and this runtime reads format ${FORMAT}`,
        QueueErrorCode.Format,
      );
    }
    return { prefix: meta.get("prefix"), meta };
  }

  running() {
    return this.#all(`SELECT ${WITH_PAYLOAD} FROM task WHERE state = ${RUNNING} ORDER BY id`);
  }

  async counts() {
    const rows = await this.#all("SELECT state, COUNT(*) AS n, MAX(id) AS top FROM task GROUP BY state");
    const names = await this.#all(`SELECT DISTINCT name FROM task WHERE state = ${WAITING}`);
    const of = (state) => Number(rows.find((r) => Number(r.state) === state)?.n ?? 0);
    return {
      waiting: of(WAITING),
      failed: of(FAILED),
      top: Math.max(0, ...rows.map((r) => Number(r.top))),
      names: names.map((r) => r.name),
    };
  }

  waiting(name, now, limit) {
    return this.#all(
      `SELECT ${WITH_PAYLOAD} FROM task WHERE state = ${WAITING} AND name = ? AND run_at <= ?
       ORDER BY priority DESC, run_at, id LIMIT ?`,
      [name, now, limit],
    );
  }

  later(at, id, limit) {
    return this.#all(
      `SELECT ${WITH_PAYLOAD} FROM task WHERE state = ${WAITING} AND run_at >= ? AND (run_at > ? OR id > ?)
       ORDER BY run_at, id LIMIT ?`,
      [at, at, id, limit],
    );
  }

  async payloads(ids) {
    const rows = await this.#all("SELECT id, payload FROM task WHERE id IN (SELECT value FROM json_each(?))", [
      JSON.stringify(ids),
    ]);
    return new Map(rows.map((r) => [Number(r.id), r.payload]));
  }

  async keys(names) {
    const rows = await this.#all("SELECT key, id, until FROM used_key WHERE key IN (SELECT value FROM json_each(?))", [
      JSON.stringify(names),
    ]);
    return new Map(rows.map((r) => [r.key, { id: Number(r.id), until: r.until === null ? null : Number(r.until) }]));
  }

  async get(id) {
    return (await this.#all(`SELECT ${WITH_PAYLOAD} FROM task WHERE id = ?`, [id]))[0] ?? null;
  }

  failed(at, id, limit) {
    return this.#all(
      `SELECT ${COLUMNS}, payload FROM task WHERE state = ${FAILED} AND failed_at <= ? AND (failed_at < ? OR id < ?)
       ORDER BY failed_at DESC, id DESC LIMIT ?`,
      [at, at, id, limit],
    );
  }

  commit(batch) {
    return this.#run(() =>
      this.#db.transaction(async (tx) => {
        const ids = (sql, list) => (list.length === 0 ? null : tx.execute(sql, [JSON.stringify(list)]));
        const many = (sql, rows) => (rows.length === 0 ? null : tx.executeMany(sql, rows));
        await ids("DELETE FROM task WHERE id IN (SELECT value FROM json_each(?))", batch.deletes);
        await many(
          `UPDATE task SET state = ${WAITING}, run_at = ?, attempts = ?, error = ?, failed_at = NULL WHERE id = ?`,
          batch.waits.map((w) => [w.runAt, w.attempts, w.error, w.id]),
        );
        await many(
          `UPDATE task SET state = ${FAILED}, failed_at = ?, error = ? WHERE id = ?`,
          batch.fails.map((f) => [f.at, f.error, f.id]),
        );
        await many(
          `INSERT INTO task (id, name, payload, state, priority, run_at, attempts, added_at, key, keep_key)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
          batch.inserts.map((t) => [
            t.id, t.name, t.payload, t.started ? RUNNING : WAITING, t.priority, t.runAt, t.attempts, t.addedAt, t.key,
            t.keepKey,
          ]),
        );
        await ids(
          `UPDATE task SET state = ${RUNNING}, attempts = attempts + 1 WHERE id IN (SELECT value FROM json_each(?))`,
          batch.starts,
        );
        await ids("DELETE FROM used_key WHERE key IN (SELECT value FROM json_each(?))", batch.keyDrops);
        await many(
          `INSERT INTO used_key (key, id, until) VALUES (?, ?, ?)
           ON CONFLICT (key) DO UPDATE SET id = excluded.id, until = excluded.until`,
          batch.keyPuts,
        );
        await many(
          "INSERT INTO meta (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
          [...batch.meta].filter(([, value]) => value !== null),
        );
        await ids(
          "DELETE FROM meta WHERE key IN (SELECT value FROM json_each(?))",
          [...batch.meta].filter(([, value]) => value === null).map(([key]) => key),
        );
      }),
    );
  }

  /** Forgets old failures and expired keys. Answers how many failures. */
  purge(now, keepFailed, maxFailed) {
    return this.#run(() =>
      this.#db.transaction(async (tx) => {
        await tx.execute("DELETE FROM used_key WHERE until IS NOT NULL AND until <= ?", [now]);
        const old = await tx.execute(`DELETE FROM task WHERE state = ${FAILED} AND failed_at < ?`, [now - keepFailed]);
        const extra = await tx.execute(
          `DELETE FROM task WHERE id IN (SELECT id FROM task WHERE state = ${FAILED}
           ORDER BY failed_at DESC, id DESC LIMIT -1 OFFSET ?)`,
          [maxFailed],
        );
        return Number(old.changes) + Number(extra.changes);
      }),
    );
  }

  close() {
    return this.#run(() => this.#db?.close());
  }
}

const storeOf = new WeakMap();

/** A queue's storage: a SQLite file that one process owns. */
function sqlite(path) {
  const at = path instanceof URL ? path.href : path;
  if (typeof at !== "string" || at === "") throw new TypeError("sqlite(path): expected a path");
  const store = Object.freeze({ type: "sqlite", path: at });
  storeOf.set(store, () => new SqliteStore(at));
  return store;
}

// ---------------------------------------------------------------------------
// Waiting tasks, in order
// ---------------------------------------------------------------------------

class Heap {
  #items = [];
  #before;
  constructor(before) {
    this.#before = before;
  }
  get size() {
    return this.#items.length;
  }
  peek() {
    return this.#items[0];
  }
  push(item) {
    const items = this.#items;
    let i = items.push(item) - 1;
    while (i > 0) {
      const up = (i - 1) >> 1;
      if (this.#before(items[i], items[up]) >= 0) break;
      [items[i], items[up]] = [items[up], items[i]];
      i = up;
    }
  }
  pop() {
    const items = this.#items;
    const top = items[0];
    const last = items.pop();
    if (items.length === 0) return top;
    items[0] = last;
    for (let i = 0; ; ) {
      let least = i;
      for (const child of [2 * i + 1, 2 * i + 2]) {
        if (child < items.length && this.#before(items[child], items[least]) < 0) least = child;
      }
      if (least === i) return top;
      [items[i], items[least]] = [items[least], items[i]];
      i = least;
    }
  }
  /** Empties the heap, and answers what it held in order. */
  drain() {
    const items = this.#items.sort(this.#before);
    this.#items = [];
    return items;
  }
}

const startOrder = (a, b) => b.priority - a.priority || a.runAt - b.runAt || a.id - b.id;
const timeOrder = (a, b) => a.runAt - b.runAt || a.id - b.id;

// The first tasks of an order, in memory, with the rest on disk. `floor` is the
// last one held when some were left out: everything before it is here, and
// everything after it is only on disk. Null when nothing is left out.
class Window {
  floor = null;
  #heap;
  #order;
  #held; // id -> entry, shared by every window of a core
  constructor(order, held) {
    this.#order = order;
    this.#heap = new Heap(order);
    this.#held = held;
  }
  #skipGone() {
    while (this.#heap.size > 0 && this.#heap.peek().gone) this.#heap.pop();
  }
  peek() {
    this.#skipGone();
    return this.#heap.peek();
  }
  get size() {
    return this.#heap.size;
  }
  pop() {
    this.#skipGone();
    const entry = this.#heap.pop();
    this.#held.delete(entry.id);
    return entry;
  }
  add(entry) {
    if (this.floor !== null && this.#order(entry, this.floor) > 0) return;
    this.#held.set(entry.id, entry);
    this.#heap.push(entry);
    if (this.#heap.size > 2 * WINDOW) {
      const all = this.#heap.drain().filter((e) => !e.gone);
      for (const e of all.splice(WINDOW)) this.#held.delete(e.id);
      this.fill(all, all.length === WINDOW);
    }
  }
  /** Drops what is held, so that it can be read again from the disk. */
  clear() {
    for (const entry of this.#heap.drain()) if (!entry.gone) this.#held.delete(entry.id);
    this.floor = null;
  }
  fill(entries, more) {
    for (const entry of entries) {
      this.#held.set(entry.id, entry);
      this.#heap.push(entry);
    }
    this.floor = more ? entries[entries.length - 1] : null;
  }
}

const entryOf = (row) => ({
  id: Number(row.id),
  name: row.name,
  payload: row.payload ?? null,
  priority: Number(row.priority),
  runAt: Number(row.run_at),
  attempts: Number(row.attempts),
  addedAt: Number(row.added_at),
  key: row.key,
  keepKey: row.keep_key === null ? null : Number(row.keep_key),
  gone: false,
});

// ---------------------------------------------------------------------------
// The core
// ---------------------------------------------------------------------------
//
// One loop. Each turn gathers what has arrived (adds, outcomes, requests),
// chooses what can start, writes all of it in one transaction, and only then
// answers, starts and forgets. Whatever arrives during the write is the next
// turn's, which is how a busy queue shares its disk syncs.

const emptyBatch = () => ({
  inserts: [],
  starts: [],
  deletes: [],
  waits: [],
  fails: [],
  keyPuts: [],
  keyDrops: [],
  meta: new Map(),
});

const isEmpty = (b) =>
  b.inserts.length + b.starts.length + b.deletes.length + b.waits.length + b.fails.length === 0 &&
  b.keyPuts.length + b.keyDrops.length + b.meta.size === 0;

class Core {
  #store;
  #settings;
  #pool = null;
  #tasks = new Map(); // name -> settings, from the module
  #prefix = "";
  #nextId = 1;
  #waitingCount = 0;
  #failedCount = 0;

  #held = new Map(); // id -> waiting entry in memory
  #ready = new Map(); // name -> Window of due tasks
  #later = new Window(timeOrder, this.#held);
  #running = new Map(); // id -> run
  #deadlines = new Heap((a, b) => a.at - b.at);
  #perName = new Map(); // name -> { running, from, started }

  #adds = []; // { requests, resolve, reject }
  #addCount = 0;
  #room = [];
  #outcomes = []; // { run, error, permanent }
  #controls = []; // { op, id, resolve, reject }
  #schedules = [];
  #paused = new Set(); // names, and "" for the whole queue
  #nextPurge = 0;

  #wake = null;
  #nudged = false;
  #stopping = false;
  #stopped = null;
  #listeners = new Set();

  constructor(store, settings) {
    this.#store = store;
    this.#settings = settings;
  }

  get names() {
    return [...this.#tasks.keys()];
  }

  async open() {
    const { prefix, meta } = await this.#store.open();
    try {
      this.meta = meta;
      this.#prefix = prefix;
      this.#pool = new Pool(this.#settings, {
        outcomes: (list) => {
          for (const o of list) this.#outcomes.push(o);
          this.#nudge();
        },
        progress: (run, value) => {
          run.progress = value;
          this.#emit("progress", run.entry, { progress: value });
        },
        lost: (runs, error, culprit) => this.#lost(runs, error, culprit),
        report: (error) => this.report(error, null),
        ready: () => this.#nudge(),
      });
      this.#tasks = await this.#pool.start();

      const counts = await this.#store.counts();
      this.#nextId = Math.max(counts.top, Number(meta.get("last_id") ?? 0)) + 1;
      this.#waitingCount = counts.waiting;
      this.#failedCount = counts.failed;
      this.#paused = new Set(JSON.parse(meta.get("paused") ?? "[]"));
      for (const name of counts.names) {
        // On disk until its window is first filled.
        if (this.#tasks.has(name)) this.#windowOf(name).floor = BEFORE_ALL;
        else this.report(new QueueError(`tasks named "${name}" are waiting, and the module defines no such task`, QueueErrorCode.UnknownTask), null);
      }
      this.#later.floor = { runAt: Date.now(), id: Number.MAX_SAFE_INTEGER };
      await this.#recover();
      this.#openSchedules(meta);
    } catch (e) {
      this.#pool?.terminate();
      await this.#store.close().catch(() => {});
      throw e;
    }
    this.#stopped = this.#loop();
  }

  // What was running when the last process ended. Its try was counted when it
  // started, so a task that ends its process every time does run out.
  async #recover() {
    for (const row of await this.#store.running()) {
      const entry = entryOf(row);
      const run = { entry, worker: null, cancelled: false, timedOut: false, ended: true, progress: undefined };
      this.#running.set(entry.id, run);
      this.#countOf(entry.name).running++;
      this.#outcomes.push({
        run,
        error: { name: "QueueError", message: "the queue's process ended while the task was running", code: QueueErrorCode.Interrupted },
        permanent: false,
        now: true,
      });
    }
  }

  // ---- what arrives ----

  add(requests) {
    if (this.#stopping) return Promise.reject(stoppedError());
    for (const r of requests) {
      if (!this.#tasks.has(r.name)) {
        const known = this.names.map((n) => `"${n}"`).join(", ") || "none";
        return Promise.reject(
          new QueueError(`no task named "${r.name}" is defined — the queue's tasks: ${known}`, QueueErrorCode.UnknownTask),
        );
      }
    }
    if (requests.length === 0) return Promise.resolve([]);
    return new Promise((resolve, reject) => {
      this.#adds.push({ requests, resolve, reject });
      this.#addCount += requests.length;
      this.#nudge();
    });
  }

  /** Resolves when there is room for more adds: a socket is read no faster. */
  room() {
    if (this.#addCount < BACKLOG || this.#stopping) return null;
    return new Promise((resolve) => this.#room.push(resolve));
  }

  control(op, id) {
    if (this.#stopping) return Promise.reject(stoppedError());
    const number = this.#numberOf(id);
    if (number === null) return Promise.resolve(false);
    return new Promise((resolve, reject) => {
      this.#controls.push({ op, id: number, resolve, reject });
      this.#nudge();
    });
  }

  pause(name, on) {
    if (this.#stopping) return Promise.reject(stoppedError());
    if (name !== null && !this.#tasks.has(name)) {
      return Promise.reject(new QueueError(`no task named "${name}" is defined`, QueueErrorCode.UnknownTask));
    }
    return new Promise((resolve, reject) => {
      this.#controls.push({ op: on ? "pause" : "resume", id: name ?? "", resolve, reject });
      this.#nudge();
    });
  }

  // ---- what is asked ----

  #publicId(id) {
    return `${this.#prefix}-${id}`;
  }

  #numberOf(id) {
    if (typeof id !== "string") throw new TypeError("expected a task id");
    const at = id.lastIndexOf("-");
    const number = Number(id.slice(at + 1));
    return id.slice(0, at) === this.#prefix && Number.isSafeInteger(number) && number > 0 ? number : null;
  }

  async get(id) {
    const number = this.#numberOf(id);
    if (number === null) return null;
    const row = await this.#store.get(number);
    if (row === null) return null;
    const run = this.#running.get(number);
    return this.#describe(row, run?.progress);
  }

  #describe(row, progress) {
    const state = ["waiting", "running", "failed"][Number(row.state)];
    return {
      id: this.#publicId(Number(row.id)),
      name: row.name,
      state,
      attempts: Number(row.attempts),
      priority: Number(row.priority),
      addedAt: Number(row.added_at),
      runAt: Number(row.run_at),
      key: row.key,
      ...(progress === undefined ? {} : { progress }),
      ...(row.failed_at === null ? {} : { failedAt: Number(row.failed_at) }),
      ...(row.error === null ? {} : { error: JSON.parse(row.error) }),
    };
  }

  async failed(limit, before) {
    let at = Number.MAX_SAFE_INTEGER;
    let id = Number.MAX_SAFE_INTEGER;
    if (before !== null) {
      const row = await this.#store.get(this.#numberOf(before) ?? 0);
      if (row === null || row.failed_at === null) return [];
      at = Number(row.failed_at);
      id = Number(row.id);
    }
    return (await this.#store.failed(at, id, limit)).map((row) => ({
      ...this.#describe(row),
      payload: JSON.parse(row.payload),
    }));
  }

  stats() {
    return {
      waiting: this.#waitingCount,
      running: this.#running.size,
      failed: this.#failedCount,
      paused: this.#paused.has(""),
      pausedTasks: [...this.#paused].filter((n) => n !== "").sort(),
    };
  }

  // ---- telling others ----

  listen(listener) {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  }

  #emit(type, entry, more) {
    if (this.#listeners.size === 0) return;
    const event = { type, id: this.#publicId(entry.id), name: entry.name, at: Date.now(), ...more };
    for (const listener of this.#listeners) listener(event);
  }

  report(error, task) {
    try {
      this.#settings.onError(error, task);
    } catch (e) {
      console.error("queue: onError threw", e);
    }
  }

  // ---- the loop ----

  // Remembered as well as sent: one that arrives during a turn has nobody
  // asleep to wake, and must keep the loop from going to sleep after it.
  #nudge() {
    this.#nudged = true;
    const wake = this.#wake;
    this.#wake = null;
    wake?.();
  }

  #windowOf(name) {
    let window = this.#ready.get(name);
    if (window === undefined) this.#ready.set(name, (window = new Window(startOrder, this.#held)));
    return window;
  }

  #countOf(name) {
    let count = this.#perName.get(name);
    if (count === undefined) this.#perName.set(name, (count = { running: 0, from: 0, started: 0 }));
    return count;
  }

  async #loop() {
    for (;;) {
      if (this.#stopping && this.#adds.length + this.#outcomes.length + this.#controls.length === 0) return;
      let busy;
      this.#nudged = false;
      try {
        busy = await this.#oneTurn();
      } catch (e) {
        // The store refused: its disk is full, or gone. What was asked for has
        // been answered; what has happened is written on a later turn.
        this.report(e, null);
        if (this.#stopping) return;
        await this.#sleep(1000, true);
        continue;
      }
      if (!busy) await this.#sleep(this.#untilNext());
    }
  }

  #hasWork() {
    return this.#adds.length + this.#outcomes.length + this.#controls.length > 0;
  }

  #sleep(ms, evenWithWork = false) {
    if (this.#nudged && !evenWithWork) return null;
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        this.#wake = null;
        resolve();
      }, ms);
      this.#wake = () => {
        clearTimeout(timer);
        resolve();
      };
    });
  }

  #untilNext() {
    const now = Date.now();
    let at = Math.min(now + LONGEST_SLEEP, this.#nextPurge);
    const soonest = this.#later.peek();
    if (soonest !== undefined) at = Math.min(at, soonest.runAt);
    const deadline = this.#deadlines.peek();
    if (deadline !== undefined) at = Math.min(at, deadline.at);
    if (!this.#stopping) {
      for (const schedule of this.#schedules) at = Math.min(at, schedule.next);
      for (const [name, window] of this.#ready) {
        const { rate } = this.#tasks.get(name);
        if (rate !== null && window.peek() !== undefined && !this.#paused.has(name)) {
          const count = this.#countOf(name);
          if (count.started >= rate.max) at = Math.min(at, count.from + rate.per);
        }
      }
    }
    return Math.max(0, at - now);
  }

  async #oneTurn() {
    const now = Date.now();
    this.#enforceDeadlines(now);
    if (now >= this.#nextPurge) {
      this.#nextPurge = now + PURGE_EVERY;
      this.#failedCount -= await this.#store.purge(now, this.#settings.keepFailed, this.#settings.maxFailed);
    }
    await this.#refill(now);

    const batch = emptyBatch();
    const after = []; // what to do once it is on disk
    const undo = []; // and what to put back if it is not
    const outcomes = this.#outcomes.splice(0);
    const controls = this.#controls.splice(0);
    const adds = this.#takeAdds(now);
    try {
      const keys = await this.#keysFor(outcomes, controls, adds);
      for (const o of outcomes) this.#settle(o, now, batch, keys, after);
      for (const c of controls) this.#obey(c, now, batch, keys, after, undo);
      for (const add of adds) this.#place(add, now, batch, keys, after, undo);
      await this.#start(now, batch, after, undo);
      for (const [key, use] of keys.changed) {
        if (use === null) batch.keyDrops.push(key);
        else batch.keyPuts.push([key, use.id, use.until]);
      }
      if (isEmpty(batch)) {
        for (const run of after) run();
        return outcomes.length + controls.length + adds.length > 0;
      }
      await this.#store.commit(batch);
    } catch (cause) {
      for (const put of undo.reverse()) put();
      this.#outcomes.unshift(...outcomes);
      const error = new QueueError(`the queue could not write to its store: ${cause?.message ?? cause}`, QueueErrorCode.Storage, { cause });
      for (const c of controls) c.reject(error);
      for (const add of adds) add.reject(error);
      throw error;
    }
    for (const run of after) run();
    return true;
  }

  #takeAdds(now) {
    const taken = [];
    let size = 0;
    if (!this.#stopping) {
      for (const schedule of this.#schedules) {
        if (schedule.next > now) continue;
        const next = schedule.following(now);
        taken.push({
          requests: [schedule.request],
          schedule: { key: schedule.metaKey, value: JSON.stringify({ spec: schedule.spec, next }) },
          resolve: () => {
            schedule.next = next;
          },
          reject: () => {},
        });
      }
    }
    while (this.#adds.length > 0 && size < BATCH) {
      // `shift` is linear on a long array, and this one is.
      const some = this.#adds.splice(0, 256);
      let i = 0;
      for (; i < some.length && size < BATCH; i++) {
        size += some[i].requests.length;
        taken.push(some[i]);
      }
      if (i < some.length) this.#adds.unshift(...some.slice(i));
    }
    this.#addCount -= size;
    if (this.#addCount < BACKLOG) for (const go of this.#room.splice(0)) go();
    return taken;
  }

  // The state of every key this turn touches: from the disk, then as the turn
  // changes it. `changed` is what the turn leaves to write.
  async #keysFor(outcomes, controls, adds) {
    const names = new Set();
    for (const add of adds) for (const r of add.requests) if (r.key !== undefined) names.add(r.key);
    for (const c of controls) {
      if (typeof c.id !== "number") continue;
      const running = this.#running.get(c.id);
      c.row = running ? null : await this.#store.get(c.id);
      if (c.row?.key) names.add(c.row.key);
    }
    const known = names.size === 0 ? new Map() : await this.#store.keys([...names]);
    const changed = new Map();
    return {
      changed,
      get: (key, now) => {
        const use = known.get(key);
        return use === undefined || use === null || (use.until !== null && use.until <= now) ? null : use;
      },
      set: (key, use) => {
        known.set(key, use);
        changed.set(key, use);
      },
    };
  }

  // One finished try: done, over for good, or to be tried again.
  #settle({ run, error: thrown, permanent, now: atOnce }, now, batch, keys, after) {
    const { entry } = run;
    // A handler that stops because it was told to throws whatever it likes.
    const error = thrown !== null && run.timedOut ? describeError(run.reason) : thrown;
    const settings = this.#tasks.get(entry.name);
    const release = (then) =>
      after.push(() => {
        this.#running.delete(entry.id);
        this.#countOf(entry.name).running--;
        then();
      });
    // A handler that finished has done its work, cancelled or not.
    if (error === null || run.cancelled) {
      batch.deletes.push(entry.id);
      if (entry.key !== null) {
        const kept = error === null && entry.keepKey !== null;
        keys.set(entry.key, kept ? { id: entry.id, until: now + entry.keepKey } : null);
      }
      release(() => this.#emit(error === null ? "done" : "cancelled", entry, { attempt: entry.attempts }));
      return;
    }
    const { stack, ...stored } = error;
    // Not this task's doing: its worker was ended for another's sake.
    const attempts = run.spared ? entry.attempts - 1 : entry.attempts;
    if (settings !== undefined && (permanent || attempts > settings.retries)) {
      batch.fails.push({ id: entry.id, at: now, error: JSON.stringify(stored) });
      if (entry.key !== null) keys.set(entry.key, null);
      release(() => {
        this.#failedCount++;
        this.#emit("failed", entry, { attempt: entry.attempts, error: stored });
        this.report(rebuildError(error), {
          id: this.#publicId(entry.id),
          name: entry.name,
          attempts: entry.attempts,
          key: entry.key,
        });
      });
      return;
    }
    let runAt = now;
    if (!run.spared && !atOnce && settings !== undefined) {
      const delay = Math.min(settings.backoffMax, settings.backoffDelay * 2 ** Math.min(attempts - 1, 40));
      // Half of it is random, so tasks that failed together do not return so.
      runAt = now + Math.round(delay * (0.5 + Math.random() / 2));
    }
    const next = { ...entry, runAt, attempts, gone: false };
    batch.waits.push({ id: entry.id, runAt, attempts, error: JSON.stringify(stored) });
    release(() => {
      this.#waitingCount++;
      this.#queue(next, Date.now());
      this.#emit("retry", entry, { attempt: entry.attempts, error: stored, runAt });
    });
  }

  // A request about one task, or about what may start.
  #obey(c, now, batch, keys, after, undo) {
    const answer = (value, then) =>
      after.push(() => {
        then?.();
        c.resolve(value);
      });
    if (c.op === "pause" || c.op === "resume") {
      const before = [...this.#paused];
      undo.push(() => (this.#paused = new Set(before)));
      if (c.op === "pause") this.#paused.add(c.id);
      else this.#paused.delete(c.id);
      batch.meta.set("paused", JSON.stringify([...this.#paused]));
      return answer(true);
    }
    const run = this.#running.get(c.id);
    if (run !== undefined) {
      if (c.op !== "cancel" || run.ended || run.cancelled) return answer(false);
      run.cancelled = true;
      this.#stop(run, new QueueError("the task was cancelled", QueueErrorCode.Cancelled), now);
      return answer(true);
    }
    const { row } = c;
    const state = row === null ? null : Number(row.state);
    // Two requests for one task in one turn: the first has it.
    if (row === null || batch.touched?.has(c.id)) return answer(false);
    const wanted = c.op === "cancel" ? WAITING : FAILED;
    if (state !== wanted) return answer(false);
    (batch.touched ??= new Set()).add(c.id);
    if (c.op === "retry") {
      if (!this.#tasks.has(row.name)) {
        after.push(() => c.reject(new QueueError(`no task named "${row.name}" is defined`, QueueErrorCode.UnknownTask)));
        return;
      }
      if (row.key !== null) {
        if (keys.get(row.key, now) !== null) {
          after.push(() => c.reject(new QueueError(`the key "${row.key}" is in use by a later task`, QueueErrorCode.KeyInUse)));
          return;
        }
        keys.set(row.key, { id: c.id, until: null });
      }
      batch.waits.push({ id: c.id, runAt: now, attempts: 0, error: null });
      return answer(true, () => {
        this.#failedCount--;
        this.#waitingCount++;
        this.#queue({ ...entryOf(row), runAt: now, attempts: 0 }, now);
      });
    }
    batch.deletes.push(c.id);
    if (c.op === "cancel") {
      if (row.key !== null) keys.set(row.key, null);
      // Before anything is chosen to start this turn.
      const held = this.#held.get(c.id);
      if (held !== undefined) {
        held.gone = true;
        this.#held.delete(c.id);
        undo.push(() => this.#queue({ ...held, gone: false }, now));
      }
      return answer(true, () => {
        this.#waitingCount--;
        this.#emit("cancelled", entryOf(row), { attempt: Number(row.attempts) });
      });
    }
    answer(true, () => this.#failedCount--);
  }

  // One add: a task, or the one that already has its key.
  #place(add, now, batch, keys, after, undo) {
    const fresh = add.requests.length;
    if (add.schedule === undefined && this.#waitingCount + batch.inserts.length + fresh > this.#settings.maxTasks) {
      after.push(() =>
        add.reject(new QueueError(`the queue holds ${this.#settings.maxTasks} tasks, its limit`, QueueErrorCode.Full)),
      );
      return;
    }
    const results = [];
    for (const r of add.requests) {
      const holder = r.key === undefined ? null : keys.get(r.key, now);
      if (holder !== null) {
        results.push({ id: this.#publicId(holder.id), added: false });
        continue;
      }
      const small = r.payload.length <= RESIDENT_PAYLOAD;
      const entry = {
        id: this.#nextId++,
        name: r.name,
        payload: small ? r.payload : null,
        priority: r.priority ?? 0,
        runAt: r.runAt ?? now + (r.delay ?? 0),
        attempts: 0,
        addedAt: now,
        key: r.key ?? null,
        keepKey: r.keepKey ?? null,
        gone: false,
      };
      if (entry.key !== null) keys.set(entry.key, { id: entry.id, until: null });
      const row = { ...entry, payload: r.payload, started: false };
      entry.row = row;
      batch.inserts.push(row);
      results.push({ id: this.#publicId(entry.id), added: true });
      this.#queue(entry, now);
      undo.push(() => {
        entry.gone = true;
        this.#held.delete(entry.id);
      });
      after.push(() => {
        entry.row = undefined;
        this.#waitingCount++;
        this.#emit("added", entry, { runAt: entry.runAt });
      });
    }
    if (results.some((r) => r.added)) batch.meta.set("last_id", String(this.#nextId - 1));
    if (add.schedule !== undefined) batch.meta.set(add.schedule.key, add.schedule.value);
    after.push(() => add.resolve(results));
  }

  // A waiting task's place in memory, if it has one.
  #queue(entry, now) {
    if (this.#held.has(entry.id) || this.#running.has(entry.id)) return;
    if (entry.runAt > now) this.#later.add(entry);
    else if (this.#tasks.has(entry.name)) this.#windowOf(entry.name).add(entry);
  }

  // Moves what has come due, and reads from the disk what memory left out.
  async #refill(now) {
    for (;;) {
      const entry = this.#later.peek();
      if (entry !== undefined) {
        if (entry.runAt > now) break;
        this.#later.pop();
        this.#queue(entry, now);
        continue;
      }
      const { floor } = this.#later;
      if (floor === null) break;
      const rows = (await this.#store.later(floor.runAt, floor.id, WINDOW)).map(entryOf);
      this.#later.floor = null;
      const last = rows.length === WINDOW ? rows[rows.length - 1] : null;
      for (const row of rows) this.#queue(row, now);
      this.#later.floor = last;
    }
    if (this.#paused.has("") || this.#stopping) return;
    const free = this.#pool.free;
    for (const [name, window] of this.#ready) {
      if (window.floor === null || window.size >= Math.max(free, 1) || this.#paused.has(name)) continue;
      window.clear();
      const rows = await this.#store.waiting(name, now, WINDOW);
      const entries = rows.map(entryOf).filter((e) => !this.#held.has(e.id));
      window.fill(entries, rows.length === WINDOW);
    }
  }

  #mayStart(name, now) {
    if (this.#paused.has(name)) return false;
    const { concurrency, rate } = this.#tasks.get(name);
    const count = this.#countOf(name);
    if (concurrency !== null && count.running >= concurrency) return false;
    if (rate !== null) {
      if (now - count.from >= rate.per || now < count.from) {
        count.from = now;
        count.started = 0;
      }
      if (count.started >= rate.max) return false;
    }
    return true;
  }

  // Chooses what starts now, best first across every task name.
  async #start(now, batch, after, undo) {
    if (this.#stopping || this.#paused.has("")) return;
    const chosen = [];
    for (let free = this.#pool.free; free > 0; free--) {
      let best = null;
      for (const [name, window] of this.#ready) {
        const head = window.peek();
        if (head === undefined || (best !== null && startOrder(head, best) > 0) || !this.#mayStart(name, now)) continue;
        best = head;
      }
      if (best === null) break;
      const window = this.#ready.get(best.name);
      window.pop();
      const count = this.#countOf(best.name);
      count.running++;
      count.started++;
      best.attempts++;
      if (best.row !== undefined) {
        best.row.started = true;
        best.row.attempts = 1;
      } else {
        batch.starts.push(best.id);
      }
      chosen.push(best);
      undo.push(() => {
        count.running--;
        best.attempts--;
        this.#queue(best, now);
      });
    }
    if (chosen.length === 0) return;
    const large = chosen.filter((e) => e.payload === null && e.row === undefined).map((e) => e.id);
    const payloads = large.length === 0 ? null : await this.#store.payloads(large);
    const runs = chosen.map((entry) => ({
      entry,
      payload: entry.payload ?? entry.row?.payload ?? payloads.get(entry.id),
      worker: null,
      cancelled: false,
      timedOut: false,
      spared: false,
      ended: false,
      progress: undefined,
    }));
    after.push(() => {
      this.#waitingCount -= runs.length;
      const began = Date.now();
      for (const run of runs) {
        this.#running.set(run.entry.id, run);
        // A rate is of starts, and this is the start: the write came between.
        const count = this.#countOf(run.entry.name);
        if (count.from === now) count.from = began;
        this.#deadlines.push({ at: began + this.#tasks.get(run.entry.name).timeout, run, kind: "timeout" });
        this.#emit("started", run.entry, { attempt: run.entry.attempts });
      }
      this.#pool.run(runs, (entry) => this.#publicId(entry.id));
    });
  }

  // ---- time limits, and workers that end ----

  #stop(run, reason, now) {
    this.#pool.abort(run, describeError(reason));
    this.#deadlines.push({ at: now + ABORT_GRACE, run, kind: "kill" });
  }

  #enforceDeadlines(now) {
    for (let next; (next = this.#deadlines.peek()) !== undefined && (next.at <= now || next.run.ended); ) {
      this.#deadlines.pop();
      const { run, kind } = next;
      if (run.ended) continue;
      if (kind === "kill") {
        this.#pool.kill(run);
      } else if (!run.cancelled) {
        run.timedOut = true;
        const { timeout } = this.#tasks.get(run.entry.name);
        run.reason = new QueueError(`the task was still running after ${timeout} ms`, QueueErrorCode.Timeout);
        this.#stop(run, run.reason, now);
      }
    }
  }

  // A worker ended. `culprit` is the run it was ended for, if it was; the
  // others then keep their try. With none to blame, each of them used one.
  #lost(runs, error, culprit) {
    for (const run of runs) {
      run.spared = culprit !== null && run !== culprit;
      const why = run === culprit && run.reason !== undefined ? run.reason : error;
      this.#outcomes.push({ run, error: describeError(why), permanent: false, now: run.spared });
    }
    this.#nudge();
  }

  // ---- schedules ----

  #openSchedules(meta) {
    const now = Date.now();
    this.#staleMeta = new Set([...meta.keys()].filter((k) => k.startsWith("schedule:")));
    for (const schedule of this.#settings.schedules) {
      if (!this.#tasks.has(schedule.request.name)) {
        throw new QueueError(
          `schedule "${schedule.name}": no task named "${schedule.request.name}" is defined`,
          QueueErrorCode.UnknownTask,
        );
      }
      const stored = JSON.parse(meta.get(schedule.metaKey) ?? "null");
      this.#staleMeta.delete(schedule.metaKey);
      // One that came due while the queue was down is run once, now.
      const kept = stored !== null && stored.spec === schedule.spec;
      this.#schedules.push({ ...schedule, next: kept ? stored.next : schedule.following(now), kept });
    }
  }
  #staleMeta = new Set();

  /** The schedules as they stand, written before the first turn. */
  async saveSchedules() {
    const batch = emptyBatch();
    for (const key of this.#staleMeta) batch.meta.set(key, null);
    for (const s of this.#schedules) {
      if (!s.kept) batch.meta.set(s.metaKey, JSON.stringify({ spec: s.spec, next: s.next }));
    }
    if (!isEmpty(batch)) await this.#store.commit(batch);
  }

  async setMeta(entries) {
    const batch = emptyBatch();
    for (const [key, value] of entries) batch.meta.set(key, value);
    await this.#store.commit(batch);
  }

  // ---- the end ----

  /** Starts nothing more, waits for what is running, and closes. */
  stop(grace) {
    this.stopResult ??= this.#shutdown(grace);
    return this.stopResult;
  }

  async #shutdown(grace) {
    const until = Date.now() + grace;
    this.#stopping = true;
    for (const go of this.#room.splice(0)) go();
    this.#nudge();
    await this.#stopped;
    while (this.#running.size > 0 && Date.now() < until) {
      this.#enforceDeadlines(Date.now());
      this.#nudged = false;
      if (!this.#hasWork()) await this.#sleep(Math.min(until - Date.now(), 100));
      if (this.#hasWork()) await this.#oneTurn().catch((e) => this.report(e, null));
    }
    if (this.#running.size > 0) {
      // Out of time. They run again when the queue is next served, and are not
      // charged for a stop they had no part in.
      for (const run of this.#running.values()) {
        if (run.ended) continue;
        run.ended = true;
        run.spared = true;
        const stopped = { name: "QueueError", message: "the queue stopped", code: QueueErrorCode.Interrupted };
        this.#outcomes.push({ run, error: stopped, permanent: false, now: true });
      }
    }
    this.#pool.terminate();
    if (this.#hasWork()) await this.#oneTurn().catch((e) => this.report(e, null));
    await this.#store.close();
  }
}

const stoppedError = () => new QueueError("the queue is stopping", QueueErrorCode.Stopped);
// Orders before every task: nothing of the window is in memory yet.
const BEFORE_ALL = { priority: Infinity, runAt: -Infinity, id: -1 };

// ---------------------------------------------------------------------------
// The workers, from the queue's side
// ---------------------------------------------------------------------------
//
// Each is a `Worker` whose entry is the application's module. Importing it runs
// its `defineTask()` calls, and its import of this file installs the other half
// ("Inside a worker"). A worker that ends is replaced; what it was running is
// the core's to decide.

class Pool {
  #settings;
  #on;
  #workers = [];
  #ended = false;
  // What waits before a worker is started again. Cleared at the end, or the
  // process would outlive its queue by this long.
  #timers = new Set();

  constructor(settings, on) {
    this.#settings = settings;
    this.#on = on;
  }

  /** Starts every worker. Answers the tasks their module defines. */
  async start() {
    const starting = Array.from({ length: this.#settings.workers }, (_, index) => this.#spawn(index));
    const settled = await Promise.allSettled(starting);
    const failure = settled.find((s) => s.status === "rejected");
    if (failure !== undefined) throw failure.reason;
    const tasks = new Map(settled[0].value);
    if (tasks.size === 0) {
      throw new TypeError(`${this.#settings.module} defines no tasks — it must call defineTask()`);
    }
    return tasks;
  }

  get free() {
    let free = 0;
    for (const w of this.#workers) if (w?.ready) free += this.#settings.concurrency - w.runs.size;
    return free;
  }

  #spawn(index) {
    const { module, permissions, memory } = this.#settings;
    const worker = new Worker(module, {
      name: `${WORKER_NAME}${index}`,
      permissions: [...new Set(["imports", ...permissions])],
      ...(memory === null ? {} : { memory }),
    });
    const w = { index, worker, runs: new Map(), ready: false, dead: false };
    this.#workers[index] = w;
    return new Promise((resolve, reject) => {
      const late = () => fail(new Error(`${module} did not start within ${WORKER_STARTUP} ms — its top-level code must finish`));
      const timer = this.#after(WORKER_STARTUP, late);
      const fail = (error) => {
        if (w.dead) return;
        this.#clear(timer);
        const wasReady = w.ready;
        this.#drop(w);
        if (wasReady) this.#lose(w, error, null);
        else reject(error);
      };
      worker.addEventListener("error", (event) => {
        event.preventDefault();
        fail(event.error ?? new Error(event.message));
      });
      worker.addEventListener("message", ({ data }) => {
        if (w.dead || data === null || typeof data !== "object" || !(TAG in data)) return;
        switch (data[TAG]) {
          case "listening":
            worker.postMessage({ [TAG]: "hello", module });
            break;
          case "tasks":
            this.#clear(timer);
            w.ready = true;
            resolve(data.tasks);
            break;
          case "failed":
            fail(rebuildError(data.error));
            break;
          case "done":
            this.#on.outcomes(
              data.outcomes.flatMap(({ id, error, permanent }) => {
                const run = w.runs.get(id);
                if (run === undefined || run.ended) return [];
                w.runs.delete(id);
                run.ended = true;
                return [{ run, error, permanent, now: false }];
              }),
            );
            break;
          case "progress": {
            const run = w.runs.get(data.id);
            if (run !== undefined && !run.ended) this.#on.progress(run, data.value);
            break;
          }
        }
      });
    });
  }

  #drop(w) {
    w.dead = true;
    w.ready = false;
    try {
      w.worker.terminate();
    } catch {
      // Already gone.
    }
  }

  // Replaces a worker that ended, and hands back what it was running.
  #lose(w, error, culprit) {
    const runs = [...w.runs.values()].filter((run) => !run.ended);
    for (const run of runs) run.ended = true;
    w.runs.clear();
    const lost = new QueueError(`the worker running this task ended: ${error?.message ?? error}`, QueueErrorCode.WorkerLost, {
      cause: error,
    });
    if (runs.length === 0) this.#on.report(lost);
    this.#on.lost(runs, lost, culprit);
    void this.#replace(w.index);
  }

  async #replace(index) {
    for (let wait = 1000; !this.#ended; wait = Math.min(wait * 2, 60_000)) {
      try {
        await this.#spawn(index);
        this.#on.ready();
        return;
      } catch (e) {
        if (this.#ended) return;
        this.#on.report(new QueueError(`a worker could not be started again: ${e?.message ?? e}`, QueueErrorCode.WorkerLost, { cause: e }));
        await new Promise((resolve) => this.#after(wait, resolve));
      }
    }
  }

  #after(ms, then) {
    const timer = setTimeout(() => {
      this.#timers.delete(timer);
      then();
    }, ms);
    this.#timers.add(timer);
    return timer;
  }

  #clear(timer) {
    clearTimeout(timer);
    this.#timers.delete(timer);
  }

  /** Hands out `runs`, which are no more than `free`, evenly. */
  run(runs, idOf) {
    const lots = new Map();
    for (const run of runs) {
      let least = null;
      for (const w of this.#workers) {
        if (w.ready && w.runs.size < this.#settings.concurrency && (least === null || w.runs.size < least.runs.size)) least = w;
      }
      if (least === null) {
        // A worker ended while the start was being written.
        run.ended = true;
        this.#on.lost([run], new QueueError("the worker ended before the task began", QueueErrorCode.WorkerLost), NOBODY);
        continue;
      }
      const { entry } = run;
      run.worker = least;
      least.runs.set(entry.id, run);
      if (!lots.has(least)) lots.set(least, []);
      lots.get(least).push({ id: entry.id, name: entry.name, taskId: idOf(entry), attempt: entry.attempts, payload: run.payload });
      run.payload = undefined;
    }
    for (const [w, tasks] of lots) w.worker.postMessage({ [TAG]: "run", tasks });
  }

  abort(run, reason) {
    if (run.worker !== null && !run.worker.dead) run.worker.worker.postMessage({ [TAG]: "abort", id: run.entry.id, reason });
  }

  /** Ends the worker of a handler that would not stop. */
  kill(run) {
    const w = run.worker;
    if (w === null || w.dead) return;
    this.#drop(w);
    this.#lose(w, new Error("another task on it did not stop when told to"), run);
  }

  terminate() {
    this.#ended = true;
    for (const timer of this.#timers) this.#clear(timer);
    for (const w of this.#workers) if (w !== undefined && !w.dead) this.#drop(w);
  }
}

// A culprit that is no run: everyone else is spared.
const NOBODY = {};

// ---------------------------------------------------------------------------
// Inside a worker
// ---------------------------------------------------------------------------

const inWorker =
  typeof DedicatedWorkerGlobalScope === "function" &&
  globalThis instanceof DedicatedWorkerGlobalScope &&
  String(globalThis.name).startsWith(WORKER_NAME);

if (inWorker) {
  const post = globalThis.postMessage.bind(globalThis);
  const controllers = new Map(); // id -> AbortController
  let outcomes = [];

  // Outcomes of one moment go in one message.
  const finish = (outcome) => {
    controllers.delete(outcome.id);
    if (outcomes.push(outcome) === 1) {
      queueMicrotask(() => {
        post({ [TAG]: "done", outcomes });
        outcomes = [];
      });
    }
  };

  const run = async ({ id, name, taskId, attempt, payload }) => {
    const controller = new AbortController();
    controllers.set(id, controller);
    try {
      const { handler } = definitions.get(name);
      const context = Object.freeze({
        id: taskId,
        name,
        attempt,
        signal: controller.signal,
        progress(value) {
          checkJson(value, "", 0);
          if (controllers.has(id)) post({ [TAG]: "progress", id, value });
        },
      });
      await handler(JSON.parse(payload), context);
      finish({ id, error: null, permanent: false });
    } catch (e) {
      const error = describeError(e);
      if (typeof e?.stack === "string") error.stack = clip(e.stack, 8000);
      finish({ id, error, permanent: e instanceof PermanentError });
    }
  };

  globalThis.addEventListener("message", async ({ data }) => {
    if (data === null || typeof data !== "object" || !(TAG in data)) return;
    switch (data[TAG]) {
      case "hello":
        try {
          await import(data.module);
          post({ [TAG]: "tasks", tasks: [...definitions].map(([name, { settings }]) => [name, settings]) });
        } catch (e) {
          post({ [TAG]: "failed", error: describeError(e) });
        }
        break;
      case "run":
        for (const task of data.tasks) void run(task);
        break;
      case "abort":
        controllers.get(data.id)?.abort(rebuildError(data.reason));
        break;
    }
  });
  post({ [TAG]: "listening" });
}

// ---------------------------------------------------------------------------
// The socket: lines of JSON
// ---------------------------------------------------------------------------
//
// A request is `{ i, op, … }` and its answer `{ i, r }` or `{ i, e }`. An event
// is `{ v }`. The first request is `hello`, which names the protocol.

async function* linesOf(readable) {
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let held = "";
  for await (const chunk of readable) {
    held += decoder.decode(chunk, { stream: true });
    if (held.includes("\n")) {
      const lines = held.split("\n");
      held = lines.pop();
      yield lines;
    }
    if (held.length > LINE_LIMIT) throw new QueueError("a message is too long", QueueErrorCode.Protocol);
  }
}

// Writes what is said in one moment as one chunk, and knows what is unread.
class Outbox {
  unread = 0;
  #writer;
  #text = "";
  #failed;
  constructor(writable, failed) {
    this.#writer = writable.getWriter();
    this.#failed = failed;
  }
  send(message) {
    if (this.#text === "") queueMicrotask(() => this.#flush());
    this.#text += `${JSON.stringify(message)}\n`;
  }
  #flush() {
    const bytes = utf8.encode(this.#text);
    this.#text = "";
    this.unread += bytes.byteLength;
    this.#writer.write(bytes).then(
      () => (this.unread -= bytes.byteLength),
      (e) => this.#failed(e),
    );
  }
}

class Server {
  #core;
  #listener;
  #sockets = new Set();
  constructor(core, listener) {
    this.#core = core;
    this.#listener = listener;
    void this.#accept();
  }

  async #accept() {
    try {
      for await (const socket of this.#listener) void this.#serve(socket);
    } catch (e) {
      this.#core.report(e, null);
    }
  }

  async #serve(socket) {
    this.#sockets.add(socket);
    const close = () => void socket.close().catch(() => {});
    const out = new Outbox(socket.writable, close);
    let greeted = false;
    let unlisten = null;
    try {
      for await (const lines of linesOf(socket.readable)) {
        for (const line of lines) {
          const request = JSON.parse(line);
          if (!greeted) {
            const { op, protocol } = request;
            if (op !== "hello" || protocol !== PROTOCOL) {
              const why = `the queue speaks protocol ${PROTOCOL}, not ${protocol} — run the same esrun version at both ends`;
              out.send({ i: request.i, e: describeError(new QueueError(why, QueueErrorCode.Protocol)) });
              continue;
            }
            greeted = true;
            out.send({ i: request.i, r: { tasks: this.#core.names } });
            continue;
          }
          if (request.op === "events") {
            unlisten ??= this.#core.listen((event) => {
              if (out.unread < UNREAD_EVENTS) out.send({ v: event });
            });
            out.send({ i: request.i, r: null });
            continue;
          }
          perform(this.#core, request.op, request.a).then(
            (r) => out.send({ i: request.i, r }),
            (e) => out.send({ i: request.i, e: describeError(e) }),
          );
        }
        await this.#core.room();
        if (out.unread > UNREAD_LIMIT) break;
      }
    } catch {
      // Not our protocol, or a connection that ended. Either way it is over,
      // and what it added is already the queue's.
    } finally {
      unlisten?.();
      this.#sockets.delete(socket);
      close();
    }
  }

  async stopAccepting() {
    await this.#listener.close().catch(() => {});
  }

  async close() {
    await Promise.all([...this.#sockets].map((s) => s.close().catch(() => {})));
  }
}

// Every request, whichever side of the socket it came from.
async function perform(core, op, a) {
  switch (op) {
    case "add":
      return core.add(checkBulk(a));
    case "cancel":
    case "retry":
    case "discard":
      return core.control(op, a);
    case "pause":
    case "resume":
      return core.pause(a === null ? null : text(a, "task", NAME_LIMIT), op === "pause");
    case "get":
      return core.get(a);
    case "failed":
      return core.failed(whole(a?.limit, "limit", 1, 1000), a.before ?? null);
    case "stats":
      return core.stats();
    default:
      throw new QueueError(`unknown request "${op}"`, QueueErrorCode.Protocol);
  }
}

// Binds the socket. One left by a process that was killed is removed first,
// when this queue's own file says it made it (D305): the lock on that file
// proves the process that did is gone.
async function listenAt(path, core) {
  const { listen } = await import("runtime:net");
  const { remove, stat } = await import("runtime:fs");
  const bind = async () => {
    const listener = listen({ path });
    await listener.addr;
    return listener;
  };
  let listener;
  try {
    listener = await bind();
  } catch (e) {
    if (e?.code !== "ERR_ADDRESS_IN_USE") throw e;
    const made = JSON.parse(core.meta.get("socket") ?? "null");
    const there = made?.path === path ? await stat(path).catch(() => null) : null;
    if (there === null || there.isFile || there.isDir || there.mtimeMs !== made.mtimeMs) throw e;
    await remove(path);
    listener = await bind();
  }
  // Without leave to look, the next start cannot tell: it says so then.
  const info = await stat(path).catch(() => null);
  await core.setMeta([["socket", info && JSON.stringify({ path, mtimeMs: info.mtimeMs })]]);
  return listener;
}

// The application's end. It dials again on the next request after a connection
// ends, so a queue that restarts is found again without the application's help.
class Remote {
  #path;
  #timeout;
  #link = null; // Promise of the open connection
  #closed = false;

  constructor(path, timeout) {
    this.#path = path;
    this.#timeout = timeout;
  }

  async connect() {
    await this.#open();
  }

  #open() {
    if (this.#closed) return Promise.reject(new QueueError("this queue was closed", QueueErrorCode.Stopped));
    if (this.#link === null) {
      const link = this.#dial();
      this.#link = link;
      link.catch(() => {
        if (this.#link === link) this.#link = null;
      });
    }
    return this.#link;
  }

  async #dial() {
    const { connect } = await import("runtime:net");
    let socket;
    try {
      socket = connect({ path: this.#path });
      await socket.opened;
    } catch (e) {
      throw new QueueError(`no queue answers at ${this.#path}: ${e?.message ?? e}`, QueueErrorCode.Unavailable, { cause: e });
    }
    const link = { socket, waiting: new Map(), seq: 0, listeners: new Set(), out: null, ended: false };
    const end = (cause) => {
      if (link.ended) return;
      link.ended = true;
      if (this.#link !== null) void this.#link.then((l) => l === link && (this.#link = null), () => {});
      const lost = new QueueError(
        "the connection to the queue ended before it answered — what was asked may have been done",
        QueueErrorCode.ConnectionLost,
        { cause },
      );
      for (const w of link.waiting.values()) w.reject(lost);
      link.waiting.clear();
      const over = this.#closed ? new QueueError("this queue was closed", QueueErrorCode.Stopped) : lost;
      for (const l of link.listeners) l(null, over);
      void socket.close().catch(() => {});
    };
    link.end = end;
    link.out = new Outbox(socket.writable, end);
    void (async () => {
      try {
        for await (const lines of linesOf(socket.readable)) {
          for (const line of lines) {
            const { i, r, e, v } = JSON.parse(line);
            if (v !== undefined) {
              for (const l of link.listeners) l(v, null);
              continue;
            }
            const waiter = link.waiting.get(i);
            link.waiting.delete(i);
            if (e !== undefined) waiter?.reject(rebuildError(e));
            else waiter?.resolve(r);
          }
        }
        end();
      } catch (e) {
        end(e);
      }
    })();
    try {
      await this.#ask(link, { op: "hello", protocol: PROTOCOL });
    } catch (e) {
      end(e);
      if (e.code !== QueueErrorCode.ConnectionLost) throw e;
      throw new QueueError(`the queue at ${this.#path} ended the connection`, QueueErrorCode.Unavailable, { cause: e });
    }
    return link;
  }

  #ask(link, request) {
    if (link.ended) return Promise.reject(new QueueError("the connection to the queue has ended", QueueErrorCode.Unavailable));
    return new Promise((resolve, reject) => {
      const i = ++link.seq;
      link.waiting.set(i, { resolve, reject, at: performance.now() });
      if (link.waiting.size === 1) this.#watch(link);
      link.out.send({ i, ...request });
    });
  }

  // One timer for a connection, not one for each request: the oldest waits
  // longest, and a `Map` keeps them in the order they were sent.
  #watch(link) {
    const [oldest] = link.waiting.values();
    if (oldest === undefined || link.ended) return;
    const left = oldest.at + this.#timeout - performance.now();
    if (left <= 0) return link.end(new Error(`no answer within ${this.#timeout} ms`));
    clearTimeout(link.timer);
    link.timer = setTimeout(() => this.#watch(link), left);
  }

  async request(op, a) {
    const opening = this.#open();
    let link = await opening;
    // It ended as this was being asked. Nothing was sent, so dial again, once
    // for everyone who finds it so.
    if (link.ended) {
      if (this.#link === opening) this.#link = null;
      link = await this.#open();
    }
    return this.#ask(link, { op, a });
  }

  async listen(listener) {
    const link = await this.#open();
    link.listeners.add(listener);
    await this.#ask(link, { op: "events" });
    return () => link.listeners.delete(listener);
  }

  async close() {
    this.#closed = true;
    const link = await this.#link?.catch(() => null);
    if (!link) return;
    clearTimeout(link.timer);
    link.end(new Error("closed"));
  }
}

class Local {
  constructor(core) {
    this.core = core;
  }
  request(op, a) {
    return perform(this.core, op, a);
  }
  async listen(listener) {
    return this.core.listen((event) => listener(event, null));
  }
}

// ---------------------------------------------------------------------------
// TaskQueue
// ---------------------------------------------------------------------------

const KEY = Symbol("queue");
const SERVE_OPTIONS = [
  "store", "module", "path", "workers", "concurrency", "permissions", "memory", "schedules", "maxTasks", "keepFailed",
  "maxFailed", "onError",
];

/** A queue: an application's connection to one, or the one this process serves. */
class TaskQueue {
  #backend;

  constructor(key, backend) {
    if (key !== KEY) throw new TypeError("use TaskQueue.serve() or TaskQueue.connect()");
    this.#backend = backend;
  }

  /** Serves a queue from this process. */
  static async serve(given) {
    options(given, SERVE_OPTIONS, "TaskQueue.serve(options)");
    const makeStore = storeOf.get(given.store);
    if (makeStore === undefined) throw new TypeError('serve({ store }): expected a store — sqlite("./queue.db")');
    let module;
    try {
      module = new URL(String(given.module)).href;
    } catch {
      throw new TypeError('serve({ module }): expected an absolute URL — new URL("./tasks.js", import.meta.url)');
    }
    const permissions = given.permissions ?? [];
    if (!Array.isArray(permissions) || permissions.some((p) => typeof p !== "string")) {
      throw new TypeError("serve({ permissions }): expected an array of permissions");
    }
    if (given.onError !== undefined && typeof given.onError !== "function") {
      throw new TypeError("serve({ onError }): expected a function");
    }
    const path = given.path === undefined ? null : text(given.path, "serve({ path })", 4096);
    const auto = Math.max(1, Math.min(4, navigator.hardwareConcurrency ?? 2));
    const settings = {
      module,
      permissions,
      workers: given.workers === undefined || given.workers === "auto" ? auto : whole(given.workers, "workers", 1, 256),
      concurrency: whole(given.concurrency ?? 10, "concurrency", 1, 10_000),
      memory: given.memory ?? null,
      maxTasks: whole(given.maxTasks ?? 1_000_000, "maxTasks", 1),
      keepFailed: duration(given.keepFailed ?? "30d", "keepFailed"),
      maxFailed: whole(given.maxFailed ?? 10_000, "maxFailed", 0),
      schedules: readSchedules(given.schedules ?? []),
      onError:
        given.onError ??
        ((error, task) => console.error(task === null ? "queue:" : `queue: task ${task.id} (${task.name}) failed:`, error)),
    };
    const core = new Core(makeStore(), settings);
    await core.open();
    try {
      await core.saveSchedules();
      const server = path === null ? null : new Server(core, await listenAt(path, core));
      return new QueueServer(KEY, core, server);
    } catch (e) {
      await core.stop(0);
      throw e;
    }
  }

  /** Connects to a queue another process serves. */
  static async connect(given) {
    options(given, ["path", "timeout"], "TaskQueue.connect(options)");
    const path = text(given.path, "connect({ path })", 4096);
    const remote = new Remote(path, duration(given.timeout ?? "30s", "timeout"));
    await remote.connect();
    return new TaskQueue(KEY, remote);
  }

  /** Adds a task. Resolves once it is on disk. */
  async add(task, payload, given) {
    return (await this.#backend.request("add", [addRequest(task, payload, given)]))[0];
  }

  /** Adds several tasks, all of them or none. */
  async addMany(tasks) {
    if (!Array.isArray(tasks)) throw new TypeError("addMany(tasks): expected an array");
    const requests = tasks.map((t) => {
      const { task, payload, ...given } = options(t, ["task", "payload", ...ADD_OPTIONS], "addMany(tasks)");
      return addRequest(task, payload, given);
    });
    return this.#backend.request("add", checkBulk(requests));
  }

  /** What is known of an unfinished or failed task, or null. */
  get(id) {
    return this.#ask("get", id);
  }

  /** Stops a task that waits or runs. False when there is none to stop. */
  cancel(id) {
    return this.#ask("cancel", id);
  }

  /** Puts a failed task back, with all its tries. */
  retry(id) {
    return this.#ask("retry", id);
  }

  /** Forgets a failed task. */
  discard(id) {
    return this.#ask("discard", id);
  }

  async #ask(op, id) {
    return this.#backend.request(op, text(id, `${op}(id)`, 100));
  }

  /** Failed tasks, the latest first. */
  async failed(given = {}) {
    const { limit = 100, before = null } = options(given, ["limit", "before"], "failed(options)");
    return this.#backend.request("failed", {
      limit: whole(limit, "limit", 1, 1000),
      before: before === null ? null : text(before, "before", 100),
    });
  }

  async stats() {
    return this.#backend.request("stats", null);
  }

  /** Starts no more tasks, or none of one name, until `resume()`. Kept across restarts. */
  async pause(task) {
    await this.#backend.request("pause", nameOf(task));
  }

  async resume(task) {
    await this.#backend.request("resume", nameOf(task));
  }

  /** What happens from now on, until the loop is left. */
  async *events() {
    const waiting = [];
    let failure = null;
    let wake = null;
    const unlisten = await this.#backend.listen((event, error) => {
      if (error !== null) failure = error;
      // A reader that fell this far behind loses the newest, not its memory.
      else if (waiting.length < BACKLOG) waiting.push(event);
      wake?.();
    });
    try {
      for (;;) {
        for (const event of waiting.splice(0)) yield event;
        if (waiting.length > 0) continue;
        if (failure?.code === QueueErrorCode.Stopped) return;
        if (failure !== null) throw failure;
        await new Promise((resolve) => (wake = resolve));
      }
    } finally {
      unlisten();
    }
  }

  /** Ends the connection. Tasks already added are not affected. */
  async close() {
    await this.#backend.close();
  }

  async [Symbol.asyncDispose]() {
    await this.close();
  }
}

const nameOf = (task) => (task === undefined ? null : text(typeof task === "object" ? task?.name : task, "task", NAME_LIMIT));

/** The queue this process serves. */
class QueueServer extends TaskQueue {
  #core;
  #server;

  constructor(key, core, server) {
    super(key, new Local(core));
    this.#core = core;
    this.#server = server;
  }

  /**
   * Takes no more tasks, gives the running ones `grace` to finish, and closes.
   * What has not finished runs again when the queue is next served.
   */
  async stop(given = {}) {
    const { grace = "10s" } = options(given, ["grace"], "stop(options)");
    const ms = duration(grace, "grace", { zero: true });
    // Refuses from this moment, whatever closing the socket takes.
    const stopped = this.#core.stop(ms);
    await this.#server?.stopAccepting();
    await stopped;
    await this.#server?.close();
  }

  async close() {
    await this.stop();
  }
}

export { TaskQueue, QueueServer, defineTask, sqlite, PermanentError, QueueError, QueueErrorCode };
export default { TaskQueue, defineTask, sqlite, PermanentError, QueueError, QueueErrorCode };
