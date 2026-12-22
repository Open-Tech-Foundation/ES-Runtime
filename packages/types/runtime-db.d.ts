declare module "runtime:db" {
  // ---------------------------------------------------------------------
  // Application tier
  // ---------------------------------------------------------------------

  /** A value a statement can bind. `bigint` binds as a 64-bit integer. */
  export type DbInput =
    | null
    | undefined
    | boolean
    | number
    | bigint
    | string
    | Date
    | Uint8Array
    | ArrayBuffer
    | ArrayBufferView;

  /** A value a column can produce. Integers outside `Number.MAX_SAFE_INTEGER` arrive as `bigint`. */
  export type DbOutput = null | number | bigint | string | Uint8Array;

  /** Parameters: an array binds by position, an object binds by name. */
  export type DbParams = readonly DbInput[] | Record<string, DbInput>;

  /** The portable error classification. A backend's own code stays on {@link DbError.backendCode}. */
  export const DbErrorCode: {
    readonly UniqueViolation: "ERR_DB_UNIQUE_VIOLATION";
    readonly ForeignKeyViolation: "ERR_DB_FOREIGN_KEY_VIOLATION";
    readonly NotNullViolation: "ERR_DB_NOT_NULL_VIOLATION";
    readonly CheckViolation: "ERR_DB_CHECK_VIOLATION";
    readonly Deadlock: "ERR_DB_DEADLOCK";
    readonly SerializationFailure: "ERR_DB_SERIALIZATION_FAILURE";
    readonly Busy: "ERR_DB_BUSY";
    readonly Throttled: "ERR_DB_THROTTLED";
    readonly NotFound: "ERR_DB_NOT_FOUND";
    readonly ConnectionLost: "ERR_DB_CONNECTION_LOST";
    readonly AuthFailed: "ERR_DB_AUTH_FAILED";
    readonly Timeout: "ERR_DB_TIMEOUT";
    readonly Syntax: "ERR_DB_SYNTAX";
    readonly UndefinedTable: "ERR_DB_UNDEFINED_TABLE";
    readonly UndefinedColumn: "ERR_DB_UNDEFINED_COLUMN";
    readonly ReadOnly: "ERR_DB_READ_ONLY";
    readonly QueryForm: "ERR_DB_QUERY_FORM";
    readonly Unsupported: "ERR_DB_UNSUPPORTED";
    readonly Closed: "ERR_DB_CLOSED";
    readonly ConnectionBusy: "ERR_DB_CONNECTION_BUSY";
    readonly Backend: "ERR_DB_BACKEND";
  };

  /**
   * A database failure.
   *
   * `code` is layered: the driver's own classification wins, then a stable host
   * code (`ERR_CAPABILITY_DENIED`, `ERR_JAIL_ESCAPE`, …) if there is one, then
   * `ERR_DB_BACKEND`. A denied capability stays a denied capability.
   */
  export class DbError extends Error {
    constructor(
      message: string,
      options?: { code?: string; backendCode?: string; cause?: unknown },
    );
    readonly code: string;
    /** The backend's own code, where it had one. */
    readonly backendCode?: string;
  }

  /**
   * What a column can produce, when the backend is not the built-in one.
   *
   * `DbOutput` describes what `sqlite` produces and is the default a `Row` is
   * typed with. A driver decoding `timestamptz` into a `Temporal.Instant` or
   * `jsonb` into an object is doing its job, not exceeding it, and says so by
   * declaring its own value type: `Rows<Row<PgValue>>`.
   */

  /** A column of a result set, described once per query. */
  export interface Column {
    readonly name: string;
    /** The declared type, where the backend reports one. Advisory. */
    readonly declType: string | null;
  }

  /**
   * A result row: a **lazy view** over its batch, with one getter per column,
   * so a column nobody reads costs nothing.
   *
   * Because the getters live on the prototype, `{ ...row }` does **not** copy
   * the columns — use {@link Row.toObject}. Nothing internal leaks through a
   * spread either; it yields an empty object.
   */
  export interface Row<V = DbOutput> {
    readonly [column: string]: V | (() => unknown);
    /** The columns as an array, in query order. */
    values(): V[];
    /** The row as a plain object — how a row is materialized. */
    toObject(): Record<string, V>;
    toJSON(): Record<string, V>;
  }

  /**
   * An async-iterable result set, pulled one batch at a time. Never the whole
   * result: a table larger than memory streams through at the cost of a batch.
   * Stopping early closes the cursor.
   */
  /**
   * Where a `Rows` gets its batches. A driver supplies one of these; the
   * iteration, early-exit and close discipline come from `Rows` itself.
   */
  export interface RowSource {
    /**
     * The next batch. `done` ends the result.
     *
     * A batch arrives one of two ways, and which one is the backend's nature
     * rather than its choice. `bytes` + `rows` is the shared layout, for
     * anything that read its values off a socket or out of an engine — pair it
     * with {@link defineRowShape}. `records` is for a backend whose values are
     * already JavaScript, and each record is an array of values in column
     * order — pair it with {@link defineRecordShape}.
     */
    next(
      maxBytes: number,
    ): Promise<
      | { bytes: Uint8Array; rows: number; done: boolean; records?: undefined }
      | { records: readonly unknown[][]; done: boolean }
    >;
    /** Called once, however the iteration ended. */
    close(): Promise<void>;
    /** `true` when the backend finished the result without opening a cursor. */
    exhausted?: boolean;
  }

  export class Rows<R extends Row<unknown> = Row> implements AsyncIterable<R> {
    constructor(source: RowSource, shape: RowShape | RecordShape);
    /**
     * Rows already in hand, as a result set — for a backend whose answer is
     * JavaScript rather than bytes. The records are wrapped, not encoded and
     * decoded. `columns` defaults to the union of the records' keys, in
     * first-seen order.
     */
    static fromObjects(
      records: Iterable<Record<string, unknown>>,
      columns?: readonly Column[],
    ): Rows<Row<unknown>>;
    [Symbol.asyncIterator](): AsyncIterator<R>;
    readonly columns: readonly Column[];
    /**
     * `true` when the backend finished this result without leaving a cursor
     * open — the rows came back with the query itself, so there is nothing to
     * fetch and nothing to close.
     */
    readonly exhausted: boolean;
    /** The whole result set as an array. */
    toArray(): Promise<R[]>;
    /** The first row, or `null`. Closes the cursor without reading the rest. */
    first(): Promise<R | null>;
    close(): Promise<void>;
  }

  /** What a statement run for its effect did. */
  export interface ExecuteResult {
    readonly changes: number;
    /**
     * The key the backend generated, where it generated one, and `null`
     * everywhere else — which includes every backend that has no such concept
     * and every insert that did not make one. SQLite's word for it, because
     * SQLite is where the concept comes from; the type is wider than SQLite's
     * because a generated key elsewhere is as often a string (a document id, a
     * UUID) as an integer. PostgreSQL always reports `null` and expects
     * `RETURNING`.
     */
    readonly lastInsertRowid: number | bigint | string | null;
    /**
     * One result per parameter set, from {@link Connection.executeMany}, where
     * the backend reports them — which the default batch path always does,
     * since it ran the sets one at a time and had them in hand.
     *
     * Absent when the backend answered for the batch as a whole (the embedded
     * SQLite path, a `COPY`), because inventing per-set numbers would be worse
     * than not having them. A batch of inserts against a backend that generates
     * keys is otherwise a batch whose keys are unreachable: the aggregate can
     * only carry the last.
     */
    readonly results?: readonly ExecuteResult[];
  }

  /** A query built by the {@link sql} tag: fragments and values, kept apart. */
  export class Query {
    render(dialect: Dialect): { text: string; params: DbInput[] };
  }

  /** A structured query for a backend that takes an AST rather than SQL text. */
  export interface QueryAst {
    readonly __queryAst: true;
    readonly ast: unknown;
  }

  /** Anything `query`/`execute` accepts. */
  export type Queryable = string | Query | QueryAst;

  /**
   * What a delivered message carries.
   *
   * The payload is the argument because it is what almost every caller wants;
   * the context is where a backend puts what only it has — PostgreSQL's
   * `processId`, Redis's `pattern`. `channel` is the name, always.
   */
  export type MessageHandler = (payload: unknown, context: MessageContext) => void;

  export interface MessageContext {
    /** The name the message arrived on. */
    readonly channel: string;
    /** Whatever else the backend knows about it. */
    readonly [detail: string]: unknown;
  }

  /** Per-call options every backend takes. */
  export interface CallOptions {
    /**
     * Cancels the call. The backend is asked to abandon the statement and the
     * connection is left usable; the rejection carries the signal's `reason`.
     */
    signal?: AbortSignal;
  }

  /** An open connection. */
  export interface Connection {
    readonly dialect: Dialect;
    /** The backend's name, e.g. `"sqlite"`. */
    readonly backend: string;
    /**
     * The rows are typed `unknown` on the portable surface, because what a
     * column produces is the backend's decision: `DbOutput` describes the
     * built-in one, and a driver decoding `timestamptz` into a
     * `Temporal.Instant` is doing its job. A concrete driver narrows this —
     * `sqlite` to {@link DbOutput}, `postgres` to its {@link PgValue} —
     * so precision is lost only where the backend genuinely is not known.
     */
    query(q: Queryable, params?: DbParams, options?: CallOptions): Promise<Rows<Row<unknown>>>;
    execute(q: Queryable, params?: DbParams, options?: CallOptions): Promise<ExecuteResult>;
    /**
     * Runs one statement against many parameter sets, crossing the boundary
     * once and preparing once. Runs as a single transaction unless one is
     * already open, in which case it joins that one.
     */
    executeMany(q: string | Query, rows: readonly DbParams[]): Promise<ExecuteResult>;
    /**
     * Runs `fn` in a transaction, committing when it returns and rolling back
     * when it throws. Nested calls become savepoints where the backend has
     * them, so a helper that opens one composes with a caller that already did.
     */
    transaction<T>(fn: (tx: Connection) => Promise<T>): Promise<T>;
    /**
     * Runs `fn` with a connection held for the whole of it.
     *
     * On a single connection that connection is the receiver; on a pool it is
     * one borrowed for the duration. It is on both so that code which must not
     * be spread over two connections — a session setting, a `LISTEN`, a
     * `WATCH`, a temporary table — does not have to know which kind it holds.
     */
    withConnection<T>(fn: (connection: Connection) => Promise<T>): Promise<T>;
    /**
     * Subscribes to server-pushed messages, resolving once the backend has
     * **confirmed** it — so publishing immediately afterwards cannot race the
     * subscription. Refused with `ERR_DB_UNSUPPORTED` unless
     * `dialect.supports.subscriptions`.
     *
     * Subscribing gives the connection over to delivering messages: on most
     * backends it then runs no ordinary work, by the protocol's own rule. A
     * pooled connection refuses, since a subscription needs a connection of its
     * own.
     */
    subscribe(channels: string | readonly string[], handler?: MessageHandler): Promise<void>;
    /** Unsubscribes; omitting `channels` unsubscribes from everything. */
    unsubscribe(channels?: string | readonly string[]): Promise<void>;
    /** Whether this connection has been given over to delivering messages. */
    readonly subscribed: boolean;
    /** The names it is subscribed to. */
    readonly subscriptions: readonly string[];
    /** The catch-all handler, after any handler registered for a name. */
    onMessage?: MessageHandler | undefined;
    /** Called when the delivery loop fails, since nobody is awaiting it. */
    onSubscribeError?: ((error: unknown) => void) | undefined;
    /** Whether this is still worth using at all. */
    readonly usable: boolean;
    /** Whether this is fit for the next caller — what a pool asks before reusing one. */
    readonly reusable: boolean;
    close(): Promise<void>;
    [Symbol.asyncDispose](): Promise<void>;
  }

  /** How big a pool is and how long it waits. */
  export interface PoolSettings {
    /** Connections to open at most. Default 10. */
    max?: number;
    /** How long an unused connection is kept, in ms. Default 30 000; `0` never reaps. */
    idleTimeout?: number;
    /** How long to wait for a free connection, in ms. Default 10 000; `0` waits forever. */
    acquireTimeout?: number;
  }

  /** Options every {@link connect} takes, whatever the driver. */
  export interface ConnectOptions {
    /** The driver to open with. Required. */
    driver: AnyDriver;
    /** Pool instead of opening one connection. `true` takes the defaults. */
    pool?: boolean | PoolSettings;
  }

  /** Options for the built-in {@link sqlite} driver. */
  export interface SqliteOptions {
    /**
     * Encryption key — hex string or bytes. **Never put a key in the connection
     * string**; one passed as a URL parameter is refused, because a key in a URL
     * ends up in logs, error messages and stack traces.
     */
    key?: string | Uint8Array | ArrayBuffer | ArrayBufferView;
    /** Cipher name; defaults to the backend's. */
    cipher?: string;
    /** Open without the ability to write. */
    readOnly?: boolean;
  }

  /**
   * Opens a connection with the driver you pass.
   *
   * ```js
   * import { connect, sqlite } from "runtime:db";
   * const db = await connect("sqlite:./app.db", { driver: sqlite });
   *
   * import { postgres } from "runtime:db";
   * const pg = await connect("postgres://user@host/app", { driver: postgres });
   * ```
   *
   * What comes back is **that driver's** connection, so a driver's own surface
   * — Redis's commands, PostgreSQL's `LISTEN` — is on the object `connect`
   * returned and needs no second entry point to reach.
   *
   * `pool: true` gives a pool presenting the same surface one connection does.
   *
   * `sqlite:` names a file format and a SQL dialect the way `postgres://` names
   * a wire protocol — not an implementation, which may change without the URL
   * changing. `sqlite::memory:` opens a database that exists only in memory and
   * needs no capability; every other `sqlite:` open is scoped by `--allow-read`
   * / `--allow-write` exactly as a file is.
   */
  export function connect<C extends Connection, O, P>(
    url: string,
    options: O & { driver: Driver<C, O, P>; pool: true | PoolSettings },
  ): Promise<Awaited<P>>;
  export function connect<C extends Connection, O, P>(
    url: string,
    options: O & { driver: Driver<C, O, P>; pool?: false },
  ): Promise<C>;

  /**
   * A connection to the built-in SQLite backend.
   *
   * The portable `Connection` types its rows `unknown`, because an unknown
   * backend decodes what it likes. This one is known: it produces
   * {@link DbOutput} and nothing else, so `row.name` is a `DbOutput` rather
   * than something to narrow first.
   */
  export interface SqliteConnection extends Connection {
    query(q: Queryable, params?: DbParams, options?: CallOptions): Promise<Rows>;
    transaction<T>(fn: (tx: SqliteConnection) => Promise<T>): Promise<T>;
    withConnection<T>(fn: (connection: SqliteConnection) => Promise<T>): Promise<T>;
    /**
     * Runs a script — several statements in one string — reporting what each
     * did. **No parameters.** It stops at the first statement that fails, and
     * the ones before it stay unless a transaction undoes them.
     */
    executeScript(sql: string, options?: { signal?: AbortSignal }): Promise<ExecuteResult[]>;
  }

  /** A pool of {@link SqliteConnection}s, with the surface one connection has. */
  export interface SqlitePooled extends PooledConnection {
    query(q: Queryable, params?: DbParams, options?: CallOptions): Promise<Rows>;
    transaction<T>(fn: (tx: SqliteConnection) => Promise<T>): Promise<T>;
    withConnection<T>(fn: (connection: SqliteConnection) => Promise<T>): Promise<T>;
    /** Runs a script on a borrowed connection. */
    executeScript(sql: string, options?: { signal?: AbortSignal }): Promise<ExecuteResult[]>;
  }

  /** The built-in SQLite driver — an ordinary driver, passed the ordinary way. */
  export const sqlite: Driver<SqliteConnection, SqliteOptions, SqlitePooled>;

  /**
   * Options for the built-in {@link postgres} driver. The connection string
   * carries the same things; explicit options win over it, and it wins over
   * the `PG*` environment variables (read only with the `env` permission).
   */
  export interface PgOptions {
    host?: string;
    port?: number;
    user?: string;
    password?: string;
    database?: string;
    applicationName?: string;
    /**
     * `"require"` (default) insists on verified TLS; `"prefer"` goes without it,
     * password included, when the server declines; `"disable"` never asks.
     * libpq's `"verify-ca"` and `"verify-full"` mean `"require"`.
     */
    sslmode?: "require" | "prefer" | "disable" | "verify-ca" | "verify-full";
    /**
     * Milliseconds to wait for the connection **and its handshake**. Default
     * 10 000; `0` waits forever. The URL spells it `connect_timeout`, in
     * seconds, as libpq does.
     */
    connectTimeout?: number;
    /**
     * `statement_timeout`, in milliseconds, applied to every statement and
     * enforced by the server, which cancels the statement and keeps the
     * connection. Default unset.
     */
    statementTimeout?: number;
    /**
     * Prepared statements kept per connection. Default 100; `0` keeps none and
     * sends each query as one exchange, which a transaction-mode pooler
     * (PgBouncer) needs unless it tracks prepared statements.
     */
    preparedStatementCacheSize?: number;
    /**
     * Decode date and time columns to Temporal values. Default `true`; `false`
     * gives `Date` for timestamps and strings for dates, times and intervals.
     */
    temporal?: boolean;
    /**
     * A certificate authority (PEM) to trust besides the public roots. The URL
     * spells it `sslrootcert` and takes the certificate itself, not a path:
     * reading a file needs a permission a URL should not exercise.
     */
    sslRootCert?: string | Uint8Array;
    /** A client certificate chain (PEM) to present (DECISIONS D201). Needs `sslKey`. */
    sslCert?: string | Uint8Array;
    /** The private key belonging to `sslCert`. */
    sslKey?: string | Uint8Array;
  }

  /** Connection options, plus how big the pool is. */
  export interface PgPoolOptions extends PgOptions, PoolSettings {}

  /** A `NOTICE`, `WARNING` or error, as the server sent it. */
  export interface PgServerMessage {
    severity: string;
    /** The SQLSTATE, e.g. `"23505"`. */
    code: string;
    message: string;
    detail?: string;
    hint?: string;
    position?: string;
    schema?: string;
    table?: string;
    column?: string;
    constraint?: string;
  }

  /**
   * What a PostgreSQL column can produce: wider than {@link DbOutput}, since
   * `timestamptz` decodes to a `Temporal.Instant`, `jsonb` to the document and
   * an array type to an array. A date, timestamp or interval that is `infinity`
   * or `-infinity` is the number `Infinity` or `-Infinity`.
   */
  export type PgValue = DbOutput | boolean | Date | readonly unknown[] | object;

  /** A row from the {@link postgres} driver. */
  export type PgRow = Row<PgValue>;

  /** A connection opened with the built-in {@link postgres} driver. */
  export interface PgConnection extends Connection {
    query(q: Queryable, params?: DbParams, options?: CallOptions): Promise<Rows<PgRow>>;
    transaction<T>(fn: (tx: PgConnection) => Promise<T>): Promise<T>;
    withConnection<T>(fn: (connection: PgConnection) => Promise<T>): Promise<T>;
    /** Server parameters, as reported at the handshake and whenever one changes. */
    readonly parameters: Record<string, string>;
    /** The last `ReadyForQuery` status: `I` idle, `T` in a transaction, `E` failed. */
    readonly status: string;
    /** Called for each `NOTICE`/`WARNING` the server sends. Unset, they are discarded. */
    onNotice: ((notice: PgServerMessage) => void) | undefined;
    /**
     * Runs a script — several statements in one string — through the simple
     * query protocol, reporting what each statement did. **No parameters**:
     * use it for schema and fixed statements, not for data from outside. A
     * multi-statement string runs in one implicit transaction unless it manages
     * its own.
     */
    executeScript(
      sql: string,
      options?: { signal?: AbortSignal },
    ): Promise<{ command: string; changes: number }[]>;
    /**
     * Asks the server to cancel what this connection is running. Resolves once
     * the request is sent; the outcome shows up at the query as a `57014`
     * error, or not at all if it had already finished.
     */
    cancel(): Promise<void>;
  }

  /** A pool of {@link PgConnection}s, with the surface one connection has. */
  export interface PgPooled extends PooledConnection {
    query(q: Queryable, params?: DbParams, options?: CallOptions): Promise<Rows<PgRow>>;
    transaction<T>(fn: (tx: PgConnection) => Promise<T>): Promise<T>;
    withConnection<T>(fn: (connection: PgConnection) => Promise<T>): Promise<T>;
    /** Runs a script on a borrowed connection. */
    executeScript(
      sql: string,
      options?: { signal?: AbortSignal },
    ): Promise<{ command: string; changes: number }[]>;
  }

  /**
   * The built-in PostgreSQL driver, for `postgres:` and `postgresql:` URLs. Its
   * wire protocol runs in the runtime; connecting needs `net` for the server's
   * host and port.
   */
  export const postgres: Driver<PgConnection, PgOptions, PgPooled>;

  /**
   * Options for the built-in {@link mysql} driver. The connection string carries
   * the same things; explicit options win over it, and it wins over
   * `MYSQL_HOST`, `MYSQL_TCP_PORT` and `MYSQL_PWD` (read only with `env`).
   */
  export interface MySqlOptions {
    host?: string;
    port?: number;
    user?: string;
    password?: string;
    database?: string;
    /**
     * `"require"` (default) insists on TLS; `"prefer"` goes without it when
     * the server offers none; `"disable"` never asks. TLS is verified, so a
     * stock server's self-signed certificate needs `sslRootCert` — or
     * `"disable"`. MySQL's `ssl-mode` spellings are accepted too.
     */
    sslmode?: "require" | "prefer" | "disable" | "verify-ca" | "verify-full";
    /** A certificate authority (PEM) to trust besides the public roots. */
    sslRootCert?: string | Uint8Array;
    /** A client certificate chain (PEM) to present (DECISIONS D201). Needs `sslKey`. */
    sslCert?: string | Uint8Array;
    /** The private key belonging to `sslCert`. */
    sslKey?: string | Uint8Array;
    /** Milliseconds for the connection and its handshake. Default 10 000; `0` waits forever. */
    connectTimeout?: number;
    /**
     * A per-statement limit in milliseconds, enforced by the server: MySQL's
     * `max_execution_time` (SELECT only), MariaDB's `max_statement_time`.
     */
    statementTimeout?: number;
    /** Prepared statements kept per connection. Default 100. */
    preparedStatementCacheSize?: number;
    /** Decode date and time columns to Temporal values. Default `true`. */
    temporal?: boolean;
    /**
     * The server's RSA public key (PEM), for `caching_sha2_password` full
     * authentication over a connection without TLS.
     */
    serverPublicKey?: string;
    /**
     * Ask the server for its key when `serverPublicKey` is not given. Default
     * `false`: the key arrives over the connection it protects. The URL spells
     * it `allowPublicKeyRetrieval=true`.
     */
    allowPublicKeyRetrieval?: boolean;
  }

  /** Connection options, plus how big the pool is. */
  export interface MySqlPoolOptions extends MySqlOptions, PoolSettings {}

  /** What a MySQL column can produce: numbers, bigints, strings, bytes, documents, Temporal values. */
  export type MySqlValue = DbOutput | Date | object;

  /** A row from the {@link mysql} driver. */
  export type MySqlRow = Row<MySqlValue>;

  /** A column of a {@link mysql} result. */
  export interface MySqlColumn extends Column {
    /** The protocol's number for the column's type. */
    readonly type: number;
    /** Whether an integer column is `UNSIGNED`. */
    readonly unsigned: boolean;
  }

  /** A result from the {@link mysql} driver. */
  export interface MySqlRows extends Rows<MySqlRow> {
    readonly columns: readonly MySqlColumn[];
    /**
     * What `execute()` would have answered, when the statement returns no
     * result set, such as an `INSERT`. Absent when it returns one.
     */
    readonly outcome?: ExecuteResult;
  }

  /** A connection opened with the built-in {@link mysql} driver. */
  export interface MySqlConnection extends Connection {
    query(q: Queryable, params?: DbParams, options?: CallOptions): Promise<MySqlRows>;
    transaction<T>(fn: (tx: MySqlConnection) => Promise<T>): Promise<T>;
    withConnection<T>(fn: (connection: MySqlConnection) => Promise<T>): Promise<T>;
    /** The server's version string, from its greeting. */
    readonly serverVersion: string;
    /** This connection's id on the server — what `KILL QUERY` names. */
    readonly connectionId: number;
    /** Whether the server is MariaDB. */
    readonly mariadb: boolean;
    /**
     * Runs a script — several statements — through the text protocol. **No
     * parameters.** MySQL does not wrap a script in a transaction, and DDL
     * commits implicitly.
     */
    executeScript(
      sql: string,
      options?: { signal?: AbortSignal },
    ): Promise<{ changes: number; lastInsertRowid: number | null }[]>;
    /**
     * Stops the running statement: a second connection runs `KILL QUERY`. The
     * statement fails with `ER_QUERY_INTERRUPTED`; this connection stays usable.
     */
    cancel(): Promise<void>;
    /** Asks the server whether it is still there. */
    ping(): Promise<void>;
  }

  /** A pool of {@link MySqlConnection}s, with the surface one connection has. */
  export interface MySqlPooled extends PooledConnection {
    query(q: Queryable, params?: DbParams, options?: CallOptions): Promise<MySqlRows>;
    transaction<T>(fn: (tx: MySqlConnection) => Promise<T>): Promise<T>;
    withConnection<T>(fn: (connection: MySqlConnection) => Promise<T>): Promise<T>;
    /** Runs a script on a borrowed connection. */
    executeScript(
      sql: string,
      options?: { signal?: AbortSignal },
    ): Promise<{ changes: number; lastInsertRowid: number | null }[]>;
  }

  /**
   * The built-in MySQL (and MariaDB) driver, for `mysql:` and `mariadb:` URLs.
   * Its client/server protocol runs in the runtime; connecting needs `net` for
   * the server's host and port.
   */
  export const mysql: Driver<MySqlConnection, MySqlOptions, MySqlPooled>;

  /**
   * Options for the built-in {@link mongodb} driver. They override the same
   * options in the connection string. An option the driver does not know is
   * refused rather than ignored.
   */
  export interface MongoOptions {
    auth?: { username?: string; password?: string };
    /** Where the user is defined; the URL's database, else `admin`. */
    authSource?: string;
    /** Negotiated with the server when absent. */
    /** `MONGODB-X509` authenticates with the client certificate (`cert`/`key` or `tlsCertificateKeyFile`). */
    authMechanism?: "SCRAM-SHA-1" | "SCRAM-SHA-256" | "MONGODB-X509";
    tls?: boolean;
    ssl?: boolean;
    /** A CA bundle to trust, read through `runtime:fs` (needs `read`). */
    tlsCAFile?: string;
    /** A CA bundle to trust, as PEM. */
    ca?: string | Uint8Array;
    /** One PEM file holding the client certificate and its key, read through `runtime:fs` (DECISIONS D201). */
    tlsCertificateKeyFile?: string;
    /** A client certificate chain (PEM) to present. Needs `key`. */
    cert?: string | Uint8Array;
    /** The private key belonging to `cert`. */
    key?: string | Uint8Array;
    appName?: string;
    /** Connections the client may open; 0 for no limit. Default 100. */
    maxPoolSize?: number;
    /** Default 30000; 0 for none. */
    connectTimeoutMS?: number;
    /** A deadline for every operation, unless the call gives its own. */
    timeoutMS?: number;
    /** How long an operation waits for a suitable server. Default 30000. */
    serverSelectionTimeoutMS?: number;
    /** Connect to the one host named, whatever it is. */
    directConnection?: boolean;
    /** The replica set's name; members of another set are ignored. */
    replicaSet?: string;
    /** How often servers are checked. Default 10000; at least 500. */
    heartbeatFrequencyMS?: number;
    /** How much slower than the fastest a server may be and still be chosen. Default 15. */
    localThresholdMS?: number;
    /** The default read preference for reads. */
    readPreference?: ReadPreferenceMode;
    /** Tag sets for the read preference, tried in order. */
    readPreferenceTags?: Record<string, string>[];
    /** Secondaries further behind than this are not read from; at least 90. */
    maxStalenessSeconds?: number;
    /** Retry a write once after a network or retryable error. Default true. */
    retryWrites?: boolean;
    /** Retry a read once after a network or retryable error. Default true. */
    retryReads?: boolean;
    compressors?: string;
    w?: number | "majority" | (string & {});
    journal?: boolean;
    wtimeoutMS?: number;
    readConcernLevel?: string;
    /** `mongodb+srv://` only: the SRV service asked for. Default `mongodb`. */
    srvServiceName?: string;
    /** `mongodb+srv://` only: at most this many SRV hosts, chosen at random; 0 for all. */
    srvMaxHosts?: number;
    /** Only `false`: load-balanced deployments are not supported yet. */
    loadBalanced?: false;
  }

  export type ReadPreferenceMode = "primary" | "primaryPreferred" | "secondary" | "secondaryPreferred" | "nearest";

  /** Which members of a replica set a read may go to. */
  export type ReadPreference =
    | ReadPreferenceMode
    | { mode: ReadPreferenceMode; tags?: Record<string, string>[]; maxStalenessSeconds?: number };

  /** A MongoDB document. */
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  export type MongoDocument = Record<string, any>;

  /** A query filter: field values or query operators. */
  export type Filter<T> = { [K in keyof T]?: T[K] | MongoDocument } & MongoDocument;

  /** An update: operators (`$set`, `$inc`, …) or an aggregation pipeline. */
  export type UpdateFilter<_T> = MongoDocument | MongoDocument[];

  /**
   * A session from `client.startSession()`: operations passed it as
   * `{ session }` are related on the server, and with `causalConsistency` (the
   * default) a read in it sees the session's earlier writes.
   */
  export interface MongoSession extends AsyncDisposable {
    readonly client: MongoConnection;
    /** The session id, `{ id: UUID }`. */
    readonly id: MongoDocument;
    readonly causalConsistency: boolean;
    readonly clusterTime: MongoDocument | null;
    readonly operationTime: unknown;
    readonly hasEnded: boolean;
    /** Whether a transaction is open on this session. */
    readonly inTransaction: boolean;
    /** Starts a transaction; the session's operations run in it until it ends. */
    startTransaction(options?: TransactionOptions): void;
    /**
     * Commits. A commit of unknown outcome fails with the
     * UnknownTransactionCommitResult label and may be committed again.
     */
    commitTransaction(): Promise<void>;
    abortTransaction(): Promise<void>;
    /**
     * Runs `fn` in a transaction and commits it, retrying on
     * TransientTransactionError and an unknown commit for up to 120 seconds.
     */
    withTransaction<T>(fn: (session: MongoSession) => Promise<T>, options?: TransactionOptions): Promise<T>;
    advanceClusterTime(clusterTime: MongoDocument): void;
    advanceOperationTime(operationTime: unknown): void;
    /** Ends the session; ending twice does nothing. */
    endSession(): Promise<void>;
  }

  export interface TransactionOptions {
    readConcern?: { level: string };
    writeConcern?: WriteConcern;
    /** A transaction reads from the primary. */
    readPreference?: "primary";
    maxCommitTimeMS?: number;
  }

  /** The client as `transaction(fn)` hands it to `fn`: everything runs in the transaction. */
  export interface MongoTransaction extends MongoConnection {
    readonly session: MongoSession;
  }

  /** What every MongoDB call takes. */
  export interface MongoCallOptions {
    /** Runs the operation in this session instead of an implicit one. */
    session?: MongoSession;
    /** Stops the operation; the rejection carries the signal's `reason`. */
    signal?: AbortSignal;
    /** A deadline for this operation, in milliseconds. */
    timeoutMS?: number;
    /**
     * Where a read may go. Collection reads default to the client's; a
     * command runs on the primary unless this says otherwise.
     */
    readPreference?: ReadPreference;
  }

  export interface WriteConcern {
    w?: number | "majority" | (string & {});
    j?: boolean;
    wtimeout?: number;
  }

  export interface MongoWriteOptions extends MongoCallOptions {
    writeConcern?: WriteConcern;
    comment?: unknown;
    bypassDocumentValidation?: boolean;
    let?: MongoDocument;
  }

  export interface MongoUpdateOptions extends MongoWriteOptions {
    upsert?: boolean;
    arrayFilters?: MongoDocument[];
    hint?: string | MongoDocument;
    collation?: MongoDocument;
  }

  export interface FindOptions<T> extends MongoCallOptions {
    sort?: MongoDocument;
    projection?: MongoDocument;
    skip?: number;
    limit?: number;
    batchSize?: number;
    hint?: string | MongoDocument;
    comment?: unknown;
    maxTimeMS?: number;
    collation?: MongoDocument;
    allowDiskUse?: boolean;
    let?: MongoDocument;
    readConcern?: { level: string };
    /** @internal */
    _type?: T;
  }

  export interface AggregateOptions extends MongoCallOptions {
    batchSize?: number;
    allowDiskUse?: boolean;
    hint?: string | MongoDocument;
    comment?: unknown;
    maxTimeMS?: number;
    collation?: MongoDocument;
    let?: MongoDocument;
    writeConcern?: WriteConcern;
    readConcern?: { level: string };
  }

  export interface InsertOneResult {
    acknowledged: boolean;
    insertedId: unknown;
  }

  export interface InsertManyResult {
    acknowledged: boolean;
    insertedCount: number;
    insertedIds: Record<number, unknown>;
  }

  export interface UpdateResult {
    acknowledged: boolean;
    matchedCount: number;
    modifiedCount: number;
    upsertedCount: number;
    upsertedId: unknown;
  }

  export interface DeleteResult {
    acknowledged: boolean;
    deletedCount: number;
  }

  export interface BulkWriteResult {
    acknowledged: boolean;
    insertedCount: number;
    matchedCount: number;
    modifiedCount: number;
    deletedCount: number;
    upsertedCount: number;
    insertedIds: Record<number, unknown>;
    upsertedIds: Record<number, unknown>;
  }

  export type AnyBulkWriteOperation<T> =
    | { insertOne: { document: T } }
    | { updateOne: { filter: Filter<T>; update: UpdateFilter<T> } & MongoUpdateOptions }
    | { updateMany: { filter: Filter<T>; update: UpdateFilter<T> } & MongoUpdateOptions }
    | { replaceOne: { filter: Filter<T>; replacement: T } & MongoUpdateOptions }
    | { deleteOne: { filter: Filter<T>; hint?: string | MongoDocument; collation?: MongoDocument } }
    | { deleteMany: { filter: Filter<T>; hint?: string | MongoDocument; collation?: MongoDocument } };

  /**
   * The results of a find, an aggregation or a listing, fetched a batch at a
   * time. Read with `for await`, `toArray()` or `next()`; nothing is sent until
   * then, and the chaining methods only work before it.
   */
  export interface MongoCursor<T> extends AsyncIterable<T>, AsyncDisposable {
    sort(sort: MongoDocument): this;
    limit(n: number): this;
    skip(n: number): this;
    project(projection: MongoDocument): this;
    batchSize(n: number): this;
    /** The next document, or `null` when there are no more. */
    next(): Promise<T | null>;
    toArray(): Promise<T[]>;
    /** Releases the cursor on the server. */
    close(): Promise<void>;
  }

  /** A collection of documents of type `T`. */
  export interface MongoCollection<T extends MongoDocument = MongoDocument> {
    readonly db: MongoDb;
    readonly collectionName: string;
    /** `database.collection`. */
    readonly namespace: string;
    /** Inserts a copy of `document`, given an `_id` when it has none. */
    insertOne(document: T, options?: MongoWriteOptions): Promise<InsertOneResult>;
    insertMany(documents: readonly T[], options?: MongoWriteOptions & { ordered?: boolean }): Promise<InsertManyResult>;
    updateOne(filter: Filter<T>, update: UpdateFilter<T>, options?: MongoUpdateOptions): Promise<UpdateResult>;
    updateMany(filter: Filter<T>, update: UpdateFilter<T>, options?: MongoUpdateOptions): Promise<UpdateResult>;
    replaceOne(filter: Filter<T>, replacement: T, options?: MongoUpdateOptions): Promise<UpdateResult>;
    deleteOne(filter: Filter<T>, options?: MongoWriteOptions & { hint?: string | MongoDocument; collation?: MongoDocument }): Promise<DeleteResult>;
    deleteMany(filter: Filter<T>, options?: MongoWriteOptions & { hint?: string | MongoDocument; collation?: MongoDocument }): Promise<DeleteResult>;
    bulkWrite(operations: readonly AnyBulkWriteOperation<T>[], options?: MongoWriteOptions & { ordered?: boolean }): Promise<BulkWriteResult>;
    find(filter?: Filter<T>, options?: FindOptions<T>): MongoCursor<T>;
    findOne(filter?: Filter<T>, options?: FindOptions<T>): Promise<T | null>;
    aggregate<R extends MongoDocument = MongoDocument>(pipeline?: MongoDocument[], options?: AggregateOptions): MongoCursor<R>;
    countDocuments(filter?: Filter<T>, options?: MongoCallOptions & { skip?: number; limit?: number }): Promise<number>;
    estimatedDocumentCount(options?: MongoCallOptions & { comment?: unknown; maxTimeMS?: number }): Promise<number>;
    distinct(key: string, filter?: Filter<T>, options?: MongoCallOptions): Promise<unknown[]>;
    findOneAndUpdate(
      filter: Filter<T>,
      update: UpdateFilter<T>,
      options?: MongoUpdateOptions & { returnDocument?: "before" | "after"; projection?: MongoDocument; sort?: MongoDocument },
    ): Promise<T | null>;
    findOneAndReplace(
      filter: Filter<T>,
      replacement: T,
      options?: MongoUpdateOptions & { returnDocument?: "before" | "after"; projection?: MongoDocument; sort?: MongoDocument },
    ): Promise<T | null>;
    findOneAndDelete(filter: Filter<T>, options?: MongoWriteOptions & { projection?: MongoDocument; sort?: MongoDocument }): Promise<T | null>;
    /** Creates an index and returns its name. */
    createIndex(keys: MongoDocument, options?: MongoWriteOptions & { name?: string; unique?: boolean; sparse?: boolean; expireAfterSeconds?: number; partialFilterExpression?: MongoDocument }): Promise<string>;
    createIndexes(specs: readonly ({ key: MongoDocument; name?: string } & MongoDocument)[], options?: MongoWriteOptions): Promise<string[]>;
    dropIndex(name: string, options?: MongoWriteOptions): Promise<void>;
    dropIndexes(options?: MongoWriteOptions): Promise<void>;
    listIndexes(options?: MongoCallOptions & { batchSize?: number }): MongoCursor<MongoDocument>;
    /** Drops the collection; dropping one that is not there also succeeds. */
    drop(options?: MongoWriteOptions): Promise<boolean>;
  }

  /** A database. */
  export interface MongoDb {
    readonly client: MongoConnection;
    readonly databaseName: string;
    collection<T extends MongoDocument = MongoDocument>(name: string): MongoCollection<T>;
    /** Runs a command; a reply with `ok: 0` is thrown as a {@link DbError}. */
    command(command: MongoDocument, options?: MongoCallOptions): Promise<MongoDocument>;
    aggregate<R extends MongoDocument = MongoDocument>(pipeline?: MongoDocument[], options?: AggregateOptions): MongoCursor<R>;
    listCollections(filter?: MongoDocument, options?: MongoCallOptions & { nameOnly?: boolean; batchSize?: number }): MongoCursor<MongoDocument>;
    createCollection<T extends MongoDocument = MongoDocument>(name: string, options?: MongoCallOptions & MongoDocument): Promise<MongoCollection<T>>;
    dropCollection(name: string, options?: MongoWriteOptions): Promise<boolean>;
    dropDatabase(options?: MongoWriteOptions): Promise<boolean>;
  }

  /**
   * A client opened with the built-in {@link mongodb} driver: a pool of
   * connections to each server, kept by the runtime. `query` and `execute`
   * refuse; MongoDB is reached through `db()`.
   */
  export interface MongoConnection extends Connection {
    /** The database `name`, or the connection string's (`test` if none). */
    db(name?: string): MongoDb;
    /** Runs a command on `options.db` (default `admin`). */
    command(command: MongoDocument, options?: MongoCallOptions & { db?: string }): Promise<MongoDocument>;
    ping(options?: MongoCallOptions): Promise<void>;
    /** Starts an explicit session. */
    startSession(options?: { causalConsistency?: boolean; defaultTransactionOptions?: TransactionOptions }): MongoSession;
    /**
     * Runs `fn` in a transaction on a new session and commits it, retrying as
     * `withTransaction` does. Needs a replica set.
     */
    transaction<T>(fn: (tx: MongoTransaction) => Promise<T>, options?: TransactionOptions): Promise<T>;
  }

  /**
   * The built-in MongoDB driver, for `mongodb:` URLs (MongoDB 7.0 and later,
   * one server). Its protocol and connection pool run in the runtime; connecting
   * needs `net` for the server's host and port. Documents are BSON, with the
   * types in `runtime:serialization`'s `BSON`.
   */
  export const mongodb: Driver<MongoConnection, MongoOptions, MongoConnection>;

  /**
   * The `sql` tagged template: every interpolation becomes a parameter, never
   * text. A nested `Query` splices with its own values, so fragments compose.
   *
   * ```js
   * await db.query(sql`SELECT * FROM users WHERE id = ${id}`);
   * ```
   */
  export function sql(strings: TemplateStringsArray, ...values: DbInput[]): Query;

  /** Marks a structured query for a backend that takes an AST. */
  export function queryAst(ast: unknown): QueryAst;

  // ---------------------------------------------------------------------
  // Driver tier — for building a backend or an ORM on top
  // ---------------------------------------------------------------------

  /** How a backend spells a placeholder and quotes an identifier. */
  export class Dialect {
    constructor(options: {
      name: string;
      placeholder: (index: number) => string;
      quote?: string;
      supports?: Partial<DialectSupport>;
    });
    readonly name: string;
    readonly supports: Readonly<DialectSupport>;
    /** The placeholder for the 1-based parameter `index`. */
    placeholder(index: number): string;
    /** Quotes an identifier, doubling the quote character inside it. */
    quoteIdent(name: string): string;
  }

  export interface DialectSupport {
    /**
     * A driver may declare capabilities of its own beside these — a vector
     * index, full-text search, a graph traversal — and they survive on
     * `dialect.supports` unchanged. The names here are the ones the kit itself
     * acts on; anything else is a backend telling an ORM what it can do, which
     * is the only way an ORM can branch on a backend that did not exist when
     * the ORM was written.
     */
    [capability: string]: boolean | undefined;
    returning: boolean;
    savepoints: boolean;
    namedParameters: boolean;
    /**
     * The backend takes query **text** and `` sql`` `` templates. Default
     * `true`.
     *
     * Text, not SQL: a backend speaking Cypher, N1QL or a language of its own
     * takes text and is not a SQL backend, and the flag has to be able to say
     * so. A backend that says `false` refuses text with `ERR_DB_QUERY_FORM`,
     * the same way a text backend refuses an AST.
     */
    queryText: boolean;
    /** The backend takes {@link queryAst}. Default `false`. */
    queryAst: boolean;
    /**
     * The backend can push messages to a subscribed connection. Default
     * `false`, which makes {@link Connection.subscribe} refuse by name.
     */
    subscriptions: boolean;
    /**
     * The backend has transactions. Default `true`.
     *
     * `false` makes {@link Connection.transaction} refuse with
     * `ERR_DB_UNSUPPORTED` rather than emit a `BEGIN` the backend has never
     * heard of, and makes {@link Connection.executeMany} run its batch without
     * one — so a batch is **not** atomic there, which is why this is declared
     * rather than assumed.
     */
    transactions: boolean;
  }

  /**
   * The half of a connection every backend implements the same way. A driver
   * supplies `_query`, `_execute`, `_close` and a dialect; transactions,
   * savepoints, the closed-connection check and the error shapes come with it.
   */
  export abstract class BaseConnection implements Connection {
    constructor(options: { dialect: Dialect; backend: string });
    readonly dialect: Dialect;
    readonly backend: string;
    /**
     * Whether this connection is still worth using at all.
     *
     * A driver overrides it to account for a transport that died while nobody
     * was looking. A pool checks it before handing a connection out.
     */
    get usable(): boolean;
    /**
     * Whether this connection is fit for the **next** caller — the one question
     * a protocol-blind pool cannot answer for itself, asked by one name on
     * every backend. Defaults to alive and not inside a transaction; a driver
     * adds what its protocol knows.
     */
    get reusable(): boolean;
    query(q: Queryable, params?: DbParams, options?: CallOptions): Promise<Rows>;
    execute(q: Queryable, params?: DbParams, options?: CallOptions): Promise<ExecuteResult>;
    executeMany(q: string | Query, rows: readonly DbParams[]): Promise<ExecuteResult>;
    transaction<T>(fn: (tx: Connection) => Promise<T>): Promise<T>;
    /**
     * Runs `fn` with a connection held for the whole of it — here, this one.
     *
     * It exists on a single connection so that code which must not be spread
     * over two does not have to know whether it was handed a connection or a
     * pool. A driver overrides it only to refuse: a client with no single
     * session to offer (a cluster) says so by name.
     */
    withConnection<T>(fn: (connection: Connection) => Promise<T>): Promise<T>;
    close(): Promise<void>;
    [Symbol.asyncDispose](): Promise<void>;
    /**
     * Ask the backend to abandon whatever this connection is running.
     *
     * Override it with whatever the backend offers — an interrupt flag for an
     * in-process engine, a cancel on a second connection for a wire protocol.
     * Not overriding it means a `signal` still rejects the caller, but the work
     * runs to completion: the promise is abandoned, the statement is not.
     */
    protected _cancel(): Promise<void>;
    /**
     * Runs `work` with a signal attached, for a driver's own entry points.
     *
     * Aborting cancels and then waits, so the connection is left usable, and
     * the rejection carries the signal's `reason` rather than the backend's
     * word for a cancelled statement.
     */
    protected _withSignal<T>(
      signal: AbortSignal | undefined,
      work: () => Promise<T>,
    ): Promise<T>;
    /** Keeps a signal attached to a result set until its rows end. */
    protected _bindSignalToRows(signal: AbortSignal, rows: Rows, onAbort: () => void): Rows;
    /**
     * Throws `ERR_DB_CLOSED` if this connection is closed.
     *
     * For a driver adding methods of its own: every entry point should refuse a
     * closed connection the same way the built-in ones do.
     */
    protected _open(): void;
    subscribe(channels: string | readonly string[], handler?: MessageHandler): Promise<void>;
    unsubscribe(channels?: string | readonly string[]): Promise<void>;
    get subscribed(): boolean;
    get subscriptions(): readonly string[];
    onMessage?: MessageHandler | undefined;
    onSubscribeError?: ((error: unknown) => void) | undefined;
    /**
     * What a backend declaring `supports.subscriptions` implements. `subscribe`
     * has already refused a closed connection, checked the capability and
     * normalized one name or several into an array.
     */
    protected _subscribe(channels: string[], handler?: MessageHandler): Promise<void>;
    /** `undefined` means everything. */
    protected _unsubscribe(channels?: string[]): Promise<void>;
    /** Refuses unless the dialect declares `capability`. */
    protected _capable(capability: string, complaint: string): void;
    protected abstract _query(q: NormalizedQuery): Promise<Rows<Row<unknown>>>;
    protected abstract _execute(q: NormalizedQuery): Promise<ExecuteResult>;
    /**
     * The batch path. **Optional** — the default loops `_execute`, which is
     * correct and no faster than the loop it replaces. Override it with
     * whatever the backend does in one round trip.
     *
     * It takes the whole {@link NormalizedQuery} rather than just its text, so
     * that a backend which took an AST still has one here.
     */
    protected _executeMany(
      query: NormalizedQuery,
      sets: [DbInput[], [string, DbInput][]][],
    ): Promise<ExecuteResult>;
    /**
     * The three statements a transaction is made of.
     *
     * They default to the SQL every SQL backend spells the same way. A backend
     * that does not speak SQL overrides them — `MULTI`/`EXEC`, a protocol
     * message, an engine call — rather than inheriting a `BEGIN` it cannot use.
     *
     * `name` is the savepoint's, and is `null` at the outermost level; only a
     * backend claiming `supports.savepoints` ever sees `nested: true`.
     */
    protected _beginTransaction(scope: TransactionScope): Promise<void>;
    protected _commitTransaction(scope: TransactionScope): Promise<void>;
    protected _rollbackTransaction(scope: TransactionScope): Promise<void>;
    protected abstract _close(): Promise<void>;
  }

  /**
   * A query after the dialect has rendered it.
   *
   * Exactly one of `text` and `ast` is non-null: which one depends on the form
   * the caller used and on what the backend declared it takes.
   */
  export interface NormalizedQuery {
    /** The rendered SQL, or `null` for a backend that took an AST. */
    readonly text: string | null;
    /** The AST {@link queryAst} carried, or `null` for a SQL backend. */
    readonly ast: unknown;
    readonly positional: DbInput[];
    readonly named: [string, DbInput][];
  }

  /** How a {@link Pool} makes, checks, and destroys what it holds. */
  export interface PoolOptions<T> {
    create: () => Promise<T>;
    destroy: (resource: T) => unknown;
    /** Checked before a pooled resource is handed out again. */
    validate?: (resource: T) => boolean | Promise<boolean>;
    /** Most resources to hold at once. Default 10. */
    max?: number;
    /** How long an unused resource is kept, in ms. Default 30 000; `0` never reaps. */
    idleTimeout?: number;
    /** How long to wait for a free resource, in ms. Default 10 000; `0` waits forever. */
    acquireTimeout?: number;
  }

  /**
   * A pool of connections, or of anything else a driver has to make and keep.
   *
   * Protocol-blind: it knows how to make a thing, how to destroy one, and how
   * many to allow. What it cannot know is whether a returned connection is fit
   * to reuse — that needs the protocol, so the driver asserts it on
   * {@link Pool.release}, and anything not explicitly clean is destroyed.
   * Getting that backwards is how an aborted transaction or an open portal
   * leaks from one request into the next.
   *
   * Idle resources are swept **on use, not on a timer**: a repeating timer
   * would keep the event loop alive for as long as the pool existed, so a
   * program that had finished its work would not exit.
   */
  export class Pool<T = unknown> {
    constructor(options: PoolOptions<T>);
    /** Borrowed and idle together. */
    readonly size: number;
    readonly idle: number;
    /** Callers queued behind a full pool. */
    readonly pending: number;
    /** Usable until closed. */
    readonly usable: boolean;
    /** Always true while open: an unfit connection was destroyed, not kept. */
    readonly reusable: boolean;
    /** Always false: a pool subscribes to nothing. */
    readonly subscribed: boolean;
    readonly subscriptions: readonly string[];
    /** Refused: a subscription needs a connection of its own. */
    subscribe(channels: string | readonly string[], handler?: MessageHandler): Promise<void>;
    unsubscribe(channels?: string | readonly string[]): Promise<void>;
    acquire(): Promise<T>;
    /**
     * Returns a resource. `clean` is the driver's assertion that it is fit for
     * the next caller, and defaults to **false** — when nobody checked, the
     * safe answer is to throw it away.
     */
    release(resource: T, options?: { clean?: boolean }): void;
    /** Destroys every idle resource and refuses everyone still waiting. */
    close(): Promise<void>;
  }

  /**
   * A backend, as a value.
   *
   * Imported and handed to {@link connect} rather than installed by the side
   * effect of an import. `C` is the connection it opens, `O` the options it
   * takes, `P` its pooled form — which is what makes `connect` return the
   * driver's own connection type rather than the portable minimum.
   */
  export interface Driver<C extends Connection = Connection, O = object, P = PooledConnection> {
    /** The backend's name, e.g. `"postgres"`. Reported as `Connection.backend`. */
    readonly name: string;
    /** The schemes it takes, without colons, e.g. `["postgres", "postgresql"]`. */
    readonly schemes: readonly string[];
    readonly dialect: Dialect;
    /** Whether it takes URLs of that scheme, with or without the colon. */
    accepts(scheme: string): boolean;
    /**
     * Opens one connection. {@link connect} is how callers reach this; a driver
     * calls it directly when it opens connections of its own — a cluster client
     * following a redirect, a pool filling a slot.
     */
    open(url: string, options?: O): Promise<C>;
    /**
     * Opens the pooled form. {@link connect}'s `pool` option is this.
     *
     * May be async — a driver that has to look something up before it can pool
     * (Sentinel asking where the master is) does it here, so a misconfiguration
     * fails at `connect` rather than at the first command.
     */
    pooled(url: string, options?: O, poolOptions?: PoolSettings): P | Promise<P>;
  }

  /** Any driver, for code that holds one without caring what it opens. */
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  export type AnyDriver = Driver<Connection, any, unknown>;

  /** What {@link defineDriver} takes. */
  export interface DriverSpec<C extends Connection, O = object, P = PooledConnection> {
    name: string;
    schemes: readonly string[];
    dialect: Dialect;
    open(url: string, options: O): Promise<C>;
    /**
     * The pooled form, when the default {@link PooledConnection} is not it —
     * a driver adding its own surface to a pool, or refusing to pool a URL that
     * cannot be pooled.
     */
    pooled?(url: string, options: O, poolOptions: PoolSettings): P | Promise<P>;
  }

  /**
   * Defines a driver.
   *
   * ```js
   * export default defineDriver({
   *   name: "mydb",
   *   schemes: ["mydb"],
   *   dialect,
   *   open: (url, options) => MyConnection.connect(url, options),
   * });
   * ```
   */
  export function defineDriver<C extends Connection, O = object, P = PooledConnection>(
    spec: DriverSpec<C, O, P>,
  ): Driver<C, O, P>;

  /**
   * A pool that behaves like one connection.
   *
   * What `connect(url, { driver, pool: true })` returns. It implements the same
   * {@link Connection} surface a single connection does and borrows a real one
   * per call. A driver subclasses it to put its own surface on the pooled form.
   */
  export class PooledConnection implements Connection {
    constructor(driver: AnyDriver, url: string, options?: object, poolOptions?: PoolSettings);
    readonly dialect: Dialect;
    readonly backend: string;
    /** Borrowed and idle together. */
    readonly size: number;
    readonly idle: number;
    /** Callers queued behind a full pool. */
    readonly pending: number;
    /** True while the pool is open — what code holding "a connection" asks. */
    readonly usable: boolean;
    readonly reusable: boolean;
    /**
     * Always `false`, and `subscriptions` is always empty: a pool subscribes to
     * nothing, because a subscription needs a connection of its own.
     */
    readonly subscribed: boolean;
    readonly subscriptions: readonly string[];
    /**
     * **Refused**, and by name. Subscribing gives a connection over to
     * delivering messages, and a pool's premise is that its connections come
     * back. Open one without `pool`, which is how you would deploy a subscriber
     * anyway.
     */
    subscribe(channels: string | readonly string[], handler?: MessageHandler): Promise<never>;
    unsubscribe(channels?: string | readonly string[]): Promise<never>;
    query(q: Queryable, params?: DbParams, options?: CallOptions): Promise<Rows<Row<unknown>>>;
    execute(q: Queryable, params?: DbParams, options?: CallOptions): Promise<ExecuteResult>;
    executeMany(q: string | Query, rows: readonly DbParams[]): Promise<ExecuteResult>;
    /** Runs `fn` in a transaction on **one** connection. */
    transaction<T>(fn: (tx: Connection) => Promise<T>): Promise<T>;
    /**
     * Runs `fn` with one connection held for the whole of it — the escape hatch
     * for everything stateful across calls: a session setting, a `LISTEN`, a
     * `WATCH`.
     */
    withConnection<T>(fn: (connection: Connection) => Promise<T>): Promise<T>;
    /** Returns a borrowed connection, destroying it unless `reusable`. */
    protected _release(connection: Connection): void;
    close(): Promise<void>;
    [Symbol.asyncDispose](): Promise<void>;
  }

  /** A growable buffer with the length-prefix helpers every wire protocol needs. */
  export class ByteWriter {
    constructor(capacity?: number);
    readonly length: number;
    u8(value: number): this;
    i16(value: number): this;
    i32(value: number): this;
    i64(value: number | bigint): this;
    f64(value: number): this;
    bytes(value: Uint8Array): this;
    /** Reserves a length written once the body's size is known. */
    beginLength(): number;
    /** Back-fills a reserved length. */
    endLength(at: number, options?: { inclusive?: boolean }): this;
    finish(): Uint8Array;
  }

  /**
   * Decodes one column's span into a JS value.
   *
   * Returns `unknown` rather than {@link DbOutput}: a backend decides what its
   * types become, and a driver that turns `timestamptz` into a `Date` or
   * `jsonb` into an object is doing its job, not exceeding it. {@link DbOutput}
   * describes what the built-in backend produces, not a ceiling.
   */
  export type ColumnDecoder = (
    bytes: Uint8Array,
    view: DataView,
    start: number,
    length: number,
  ) => unknown;

  /** The accessor class for one query's result shape. */
  export interface RowShape {
    new (bytes: Uint8Array, view: DataView, offsets: Int32Array, at: number): Row;
    readonly columns: readonly Column[];
    readonly decoders: readonly ColumnDecoder[];
  }

  /**
   * Builds the accessor class for a result shape — prototype getters, not a
   * `Proxy`, so every row of a query stays on one hidden class. Omit `decoders`
   * for a backend whose values carry their own type tag.
   */
  export function defineRowShape(
    columns: readonly Column[],
    options?: { decoders?: readonly ColumnDecoder[] },
  ): RowShape;

  /** The accessor class for records — values in column order, already decoded. */
  export interface RecordShape {
    new (values: readonly unknown[]): Row;
    readonly columns: readonly Column[];
    readonly records: true;
  }

  /**
   * Builds the accessor class for a backend whose values are **already
   * JavaScript**.
   *
   * The byte layout exists because a wire protocol hands over bytes and
   * decoding them lazily is worth the machinery. A backend that never had bytes
   * — a document store answering JSON, a graph or vector service over HTTP, an
   * in-process engine holding objects — would otherwise encode its values so
   * that `decodeBatch` could immediately take them apart again. Same `Row`
   * contract either way; nothing downstream can tell which kind it holds.
   */
  export function defineRecordShape(columns: readonly Column[]): RecordShape;

  /** Walks a batch and returns its rows, decoding nothing until a column is read. */
  export function decodeBatch(bytes: Uint8Array, shape: RowShape, rowCount: number): Row[];

  /** Encodes parameters into the tagged buffer the host decodes. */
  export function encodeParams(
    positional?: readonly DbInput[],
    named?: readonly [string, DbInput][],
  ): Uint8Array;

  /** Encodes many parameter sets for one statement — a batched execute's payload. */
  export function encodeParamSets(
    sets: readonly [readonly DbInput[], readonly [string, DbInput][]][],
  ): Uint8Array;

  /** Splits a caller's parameters into positional and named. */
  export function splitParams(params?: DbParams): [DbInput[], [string, DbInput][]];

  /** Matches an error against a table of patterns, returning the first portable code. */
  export function mapError(
    e: unknown,
    table: readonly [string | RegExp, string][],
    fallback?: string | null,
  ): string | null;

  /** Rewraps a failure as a {@link DbError}, layering driver code over host code. */
  export function asDbError(e: unknown, code?: string | null): DbError;

  /** Which transaction level `_beginTransaction` and friends are running at. */
  export interface TransactionScope {
    readonly nested: boolean;
    /** The savepoint's name, or `null` at the outermost level. */
    readonly name: string | null;
  }

  /** One conformance check's outcome. */
  export interface ConformanceResult {
    readonly name: string;
    readonly ok?: boolean;
    readonly skipped?: boolean;
    /** Why it was skipped — the caller asked, or the backend cannot express it. */
    readonly reason?: string;
    readonly error?: string;
  }

  /** What {@link runBackendConformance} reports. */
  export interface ConformanceReport {
    readonly ok: boolean;
    readonly passed: number;
    readonly skipped: number;
    readonly failures: ConformanceResult[];
    readonly results: ConformanceResult[];
  }

  /**
   * Runs the conformance suite against a backend, so a driver can demonstrate
   * it behaves like the built-ins rather than intend to. `open` is called once
   * per check and must resolve to a fresh connection; each check builds and
   * drops its own table.
   *
   * Most checks are written in SQL. Against a backend that declares
   * `supports.queryText: false` those are **skipped with a reason** rather than
   * failed — a check you cannot express is not a finding — and what runs is the
   * part that holds for every backend whatever form it takes.
   */
  export function runBackendConformance(
    open: () => Promise<Connection>,
    options?: { skip?: readonly string[] },
  ): Promise<ConformanceReport>;

  const _default: {
    connect: typeof connect;
    sql: typeof sql;
    queryAst: typeof queryAst;
    sqlite: typeof sqlite;
    postgres: typeof postgres;
    mysql: typeof mysql;
    mongodb: typeof mongodb;
    defineDriver: typeof defineDriver;
    DbError: typeof DbError;
    DbErrorCode: typeof DbErrorCode;
  };
  export default _default;
}
