import type { Connection } from "runtime:db";
import { type Hold, Queue, Source } from "../shared/source.js";
import {
  DriverAdapterError,
  type ErrorPayload,
  type IsolationLevel,
  type SqlDriverAdapter,
  type SqlDriverAdapterFactory,
  type SqlQuery,
  type SqlResultSet,
  type SqlTransaction,
} from "./driver.js";

const NAME = "@opentf/esrun-prisma";

/** What differs between databases. */
export interface Backend {
  provider: "postgres" | "sqlite" | "mysql";
  query(connection: Connection, query: SqlQuery): Promise<SqlResultSet>;
  params(query: SqlQuery): unknown[];
  /** Prisma's description of a database error, or nothing if it is not one. */
  describe(error: unknown): ErrorPayload | undefined;
  /** The statements that start a transaction. */
  begin(isolationLevel: IsolationLevel | undefined): string[];
  /**
   * What a statement the server refused did to its transaction. `"open"`: it
   * goes on, which is what leaving this out means. `"aborted"`: it can only be
   * rolled back, whole or to a savepoint. `"ended"`: it is rolled back already,
   * and another statement would run outside it.
   */
  afterFailure?(connection: Connection): Promise<"open" | "aborted" | "ended">;
  connectionInfo: ReturnType<NonNullable<SqlDriverAdapter["getConnectionInfo"]>>;
  /** Runs once per connected client, before its first statement. */
  prepare?(source: Source): Promise<void>;
}

type Run = <T>(task: (connection: Connection) => Promise<T>) => Promise<T>;

class Queryable {
  readonly provider: Backend["provider"];
  readonly adapterName: string = NAME;
  protected readonly backend: Backend;
  readonly #run: Run;

  constructor(backend: Backend, run: Run) {
    this.provider = backend.provider;
    this.backend = backend;
    this.#run = run;
  }

  queryRaw(query: SqlQuery): Promise<SqlResultSet> {
    return this.attempt((connection) => this.backend.query(connection, query));
  }

  executeRaw(query: SqlQuery): Promise<number> {
    return this.attempt(async (connection) => {
      const { changes } = await connection.execute(query.sql, this.backend.params(query) as never);
      return changes;
    });
  }

  protected async attempt<T>(task: (connection: Connection) => Promise<T>): Promise<T> {
    try {
      return await this.#run(task);
    } catch (error) {
      throw adapterError(this.backend, error);
    }
  }
}

class Adapter extends Queryable implements SqlDriverAdapter {
  readonly #source: Source;

  constructor(backend: Backend, source: Source) {
    super(backend, (task) => source.run(task));
    this.#source = source;
  }

  async executeScript(script: string): Promise<void> {
    await this.attempt((connection) =>
      (connection as Connection & { executeScript(sql: string): Promise<unknown> }).executeScript(
        script,
      ),
    );
  }

  async startTransaction(isolationLevel?: IsolationLevel): Promise<SqlTransaction> {
    const begin = this.backend.begin(isolationLevel);
    let hold: Hold | undefined;
    try {
      hold = await this.#source.hold();
      for (const statement of begin) await hold.connection.execute(statement);
      return new Transaction(this.backend, hold, this.#source.pooled);
    } catch (error) {
      await hold?.release().catch(() => {});
      throw adapterError(this.backend, error);
    }
  }

  getConnectionInfo(): Backend["connectionInfo"] {
    return this.backend.connectionInfo;
  }

  /** The connection was opened by the program, which is who closes it. */
  async dispose(): Promise<void> {}
}

class Transaction extends Queryable implements SqlTransaction {
  // Leaves COMMIT and ROLLBACK to the methods below. Otherwise Prisma sends
  // them itself, and cannot tell a COMMIT that PostgreSQL answered by rolling
  // back from one that saved the work.
  readonly options = { usePhantomQuery: true };
  readonly #hold: Hold;
  readonly #pooled: boolean;
  readonly #queue: Queue;
  #failure: unknown;
  #ended = false;

  constructor(backend: Backend, hold: Hold, pooled: boolean) {
    const queue = new Queue();
    super(backend, (task) => queue.run(() => this.#track(() => task(hold.connection))));
    this.#hold = hold;
    this.#pooled = pooled;
    this.#queue = queue;
  }

  async commit(): Promise<void> {
    await this.#finish(async () => {
      if (this.#failure !== undefined) {
        throw new Error(
          "the transaction was rolled back: a statement in it failed, and the error was caught",
          { cause: this.#failure },
        );
      }
      try {
        await this.#hold.connection.execute("COMMIT");
      } catch (error) {
        throw adapterError(this.backend, error);
      }
    });
  }

  async rollback(): Promise<void> {
    await this.#finish(undefined);
  }

  async createSavepoint(name: string): Promise<void> {
    await this.attempt((connection) => connection.execute(`SAVEPOINT ${name}`));
  }

  async rollbackToSavepoint(name: string): Promise<void> {
    await this.attempt((connection) => connection.execute(`ROLLBACK TO SAVEPOINT ${name}`));
    this.#failure = undefined;
  }

  async releaseSavepoint(name: string): Promise<void> {
    await this.attempt((connection) => connection.execute(`RELEASE SAVEPOINT ${name}`));
  }

  /** Commits, or rolls back, and gives the connection up either way. */
  #finish(commit: (() => Promise<void>) | undefined): Promise<void> {
    return this.#queue.run(async () => {
      const { connection } = this.#hold;
      try {
        try {
          if (commit !== undefined) return await commit();
        } catch (error) {
          await this.#rollback(connection);
          throw error;
        }
        await this.#rollback(connection);
      } finally {
        await this.#hold.release().catch(() => {});
      }
    });
  }

  async #rollback(connection: Connection): Promise<void> {
    try {
      await connection.execute("ROLLBACK");
    } catch {
      // Either SQLite had already ended the transaction, or the connection is
      // gone. One in an unknown state must not reach the pool's next borrower.
      if (this.#pooled) await connection.close().catch(() => {});
    }
  }

  /** Remembers a failure that undid the work; a value never sent did no harm. */
  async #track<T>(task: () => Promise<T>): Promise<T> {
    if (this.#ended) {
      throw new Error("the database has already ended this transaction", {
        cause: this.#failure,
      });
    }
    try {
      return await task();
    } catch (error) {
      if ((error as { backendCode?: string }).backendCode !== undefined) {
        const state = await this.backend
          .afterFailure?.(this.#hold.connection)
          .catch(() => "ended" as const);
        if (state === "aborted" || state === "ended") this.#failure ??= error;
        this.#ended ||= state === "ended";
      }
      throw error;
    }
  }
}

function adapterError(backend: Backend, error: unknown): unknown {
  if (error instanceof DriverAdapterError) return error;
  const payload = backend.describe(error);
  if (payload === undefined) return error;
  const { code, message } = error as { code?: string; message: string };
  return new DriverAdapterError({
    originalCode: (error as { backendCode?: string }).backendCode ?? code,
    originalMessage: message,
    ...payload,
  });
}

/** The `adapter` a `PrismaClient` takes. */
export function createAdapter(backend: Backend, client: Connection): SqlDriverAdapterFactory {
  return {
    provider: backend.provider,
    adapterName: NAME,
    async connect() {
      const source = new Source(client);
      try {
        await backend.prepare?.(source);
      } catch (error) {
        throw adapterError(backend, error);
      }
      return new Adapter(backend, source);
    },
  };
}
