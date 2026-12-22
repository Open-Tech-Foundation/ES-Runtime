import type { Connection } from "runtime:db";
import {
  AbortedTransactionError,
  type CompiledQuery,
  createQueryId,
  type DatabaseConnection,
  type Driver,
  IdentifierNode,
  markAsAbortedTransactionErrorOrThrow,
  type QueryCompiler,
  type QueryResult,
  RawNode,
  type TransactionSettings,
} from "kysely";
import { type Hold, Source } from "../shared/source.js";

/** What differs between databases. */
export interface Backend {
  /** The statements that start a transaction. */
  begin(settings: TransactionSettings): string[];
  run<R>(connection: Connection, query: CompiledQuery): Promise<QueryResult<R>>;
  /**
   * What a statement the server refused did to its transaction. `"open"`: it
   * goes on, which is what leaving this out means. `"aborted"`: it can only be
   * rolled back, whole or to a savepoint. `"ended"`: it is rolled back already,
   * and another statement would run outside it.
   */
  afterFailure?(connection: Connection): Promise<"open" | "aborted" | "ended">;
  /** Whether a running statement can be stopped from another connection. */
  cancels: boolean;
}

/** A `runtime:db` connection, for as long as Kysely holds it. */
export class HeldConnection implements DatabaseConnection {
  readonly #hold: Hold;
  readonly #backend: Backend;
  readonly #pooled: boolean;
  #inTransaction = false;
  #failure: unknown;
  /** Stops the running statement, on a database that can. */
  readonly cancelQuery?: () => Promise<void>;
  /** The same, and the connection is not used again. */
  readonly killSession?: () => Promise<void>;

  constructor(hold: Hold, backend: Backend, pooled: boolean) {
    this.#hold = hold;
    this.#backend = backend;
    this.#pooled = pooled;
    if (backend.cancels) {
      const cancel = () => (hold.connection as Connection & { cancel(): Promise<void> }).cancel();
      this.cancelQuery = cancel;
      if (pooled) {
        this.killSession = async () => {
          await cancel();
          await hold.connection.close();
        };
      }
    }
  }

  executeQuery<R>(query: CompiledQuery): Promise<QueryResult<R>> {
    return this.#track(() => this.#backend.run<R>(this.#hold.connection, query));
  }

  async *streamQuery<R>(
    query: CompiledQuery,
    chunkSize: number,
  ): AsyncIterableIterator<QueryResult<R>> {
    const result = await this.#track(() =>
      this.#hold.connection.query(query.sql, query.parameters as never),
    );
    // Leaving early closes the cursor, through the loop.
    let rows: R[] = [];
    for await (const row of result) {
      rows.push(row.toObject() as R);
      if (rows.length >= chunkSize) {
        yield { rows };
        rows = [];
      }
    }
    if (rows.length > 0) yield { rows };
  }

  async begin(settings: TransactionSettings): Promise<void> {
    for (const statement of this.#backend.begin(settings)) await this.#send(statement);
    this.#inTransaction = true;
    this.#failure = undefined;
  }

  async commit(): Promise<void> {
    const cause = this.#failure;
    this.#inTransaction = false;
    // After a failure PostgreSQL answers this by rolling back, without an error.
    await this.#send("COMMIT");
    if (cause !== undefined) throw new AbortedTransactionError({ cause });
  }

  async rollback(): Promise<void> {
    this.#inTransaction = false;
    try {
      await this.#send("ROLLBACK");
    } catch (error) {
      // In an unknown state, it must not reach the pool's next borrower.
      if (this.#pooled) await this.#hold.connection.close().catch(() => {});
      throw error;
    }
  }

  async savepoint(command: string, compiled: CompiledQuery): Promise<void> {
    await this.#track(() => this.#send(compiled.sql));
    if (command === "rollback to savepoint") this.#failure = undefined;
  }

  release(): Promise<void> {
    return this.#hold.release();
  }

  #send(statement: string): Promise<unknown> {
    return this.#hold.connection.execute(statement);
  }

  /** Tells Kysely of a failure that undid the transaction. */
  async #track<T>(task: () => Promise<T>): Promise<T> {
    try {
      return await task();
    } catch (error) {
      // Only what the server refused; a value never sent did no harm.
      if (this.#inTransaction && (error as { backendCode?: string }).backendCode !== undefined) {
        const state = await this.#backend
          .afterFailure?.(this.#hold.connection)
          .catch(() => "ended" as const);
        if (state === "aborted") this.#failure ??= error;
        if (state === "ended") markAsAbortedTransactionErrorOrThrow(error);
      }
      throw error;
    }
  }
}

export class RuntimeDbDriver implements Driver {
  readonly #client: Connection;
  readonly #source: Source;
  readonly #backend: Backend;

  constructor(client: Connection, backend: Backend) {
    this.#client = client;
    this.#source = new Source(client);
    this.#backend = backend;
  }

  async init(): Promise<void> {}

  async acquireConnection(): Promise<HeldConnection> {
    return new HeldConnection(await this.#source.hold(), this.#backend, this.#source.pooled);
  }

  beginTransaction(connection: HeldConnection, settings: TransactionSettings): Promise<void> {
    return connection.begin(settings);
  }

  commitTransaction(connection: HeldConnection): Promise<void> {
    return connection.commit();
  }

  rollbackTransaction(connection: HeldConnection): Promise<void> {
    return connection.rollback();
  }

  savepoint(
    connection: HeldConnection,
    name: string,
    compile: QueryCompiler["compileQuery"],
  ): Promise<void> {
    return savepoint(connection, "savepoint", name, compile);
  }

  rollbackToSavepoint(
    connection: HeldConnection,
    name: string,
    compile: QueryCompiler["compileQuery"],
  ): Promise<void> {
    return savepoint(connection, "rollback to savepoint", name, compile);
  }

  releaseSavepoint(
    connection: HeldConnection,
    name: string,
    compile: QueryCompiler["compileQuery"],
  ): Promise<void> {
    return savepoint(connection, "release savepoint", name, compile);
  }

  releaseConnection(connection: HeldConnection): Promise<void> {
    return connection.release();
  }

  /** `db.destroy()` closes the connection or pool, as in Kysely's own dialects. */
  destroy(): Promise<void> {
    return this.#client.close();
  }
}

function savepoint(
  connection: HeldConnection,
  command: string,
  name: string,
  compile: QueryCompiler["compileQuery"],
): Promise<void> {
  // The compiler quotes the name, which is the caller's.
  const node = RawNode.create([`${command} `, ""], [IdentifierNode.create(name)]);
  return connection.savepoint(command, compile(node, createQueryId()));
}

/** Runs a statement on a database that says what a write did only when asked. */
export async function runCounted<R>(
  connection: Connection,
  { sql, parameters, query }: CompiledQuery,
): Promise<QueryResult<R>> {
  const write =
    query.kind === "InsertQueryNode" ||
    query.kind === "UpdateQueryNode" ||
    query.kind === "DeleteQueryNode" ||
    query.kind === "MergeQueryNode";
  const { returning, explain } = query as { returning?: unknown; explain?: unknown };
  if (write && returning === undefined && explain === undefined) {
    const { changes, lastInsertRowid } = await connection.execute(sql, parameters as never);
    const inserted = query.kind === "InsertQueryNode" && lastInsertRowid !== null;
    return {
      rows: [],
      numAffectedRows: BigInt(changes),
      ...(inserted ? { insertId: BigInt(lastInsertRowid) } : {}),
    };
  }
  const result = await connection.query(sql, parameters as never);
  const rows = (await result.toArray()).map((row) => row.toObject() as R);
  return write && explain === undefined ? { rows, numAffectedRows: BigInt(rows.length) } : { rows };
}
