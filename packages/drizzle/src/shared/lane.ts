import { type Context, createContext } from "runtime:context";
import type { Connection } from "runtime:db";

/** Runs one task at a time, in the order they were asked for. */
export class Queue {
  #tail: Promise<unknown> = Promise.resolve();

  run<T>(task: () => Promise<T>): Promise<T> {
    const result = this.#tail.then(task);
    // The queue outlives a failed task; only its caller hears about it.
    this.#tail = result.catch(() => {});
    return result;
  }
}

/** Where a session's statements run: the client itself, or one transaction. */
export interface Lane {
  run<T>(task: (connection: Connection) => Promise<T>): Promise<T>;
  /** A savepoint was rolled back to, and any failure since it with it. */
  recovered?(): void;
}

/** The statements around a transaction. */
export interface TransactionPlan {
  begin: string;
  /** The backend abandons the whole transaction when a statement in it fails. */
  abortsOnError: boolean;
}

interface Hold {
  client: Connection;
  open: boolean;
  outer: Hold | undefined;
}

/** The single connections the current code already holds a transaction on. */
const holds: Context<Hold | undefined> = createContext<Hold | undefined>({
  name: "esrun-drizzle.transaction",
});

/** One queue per connection, shared by every `drizzle()` made over it. */
const queues = new WeakMap<Connection, Queue>();

function queueOf(client: Connection): Queue {
  let queue = queues.get(client);
  if (queue === undefined) {
    queue = new Queue();
    queues.set(client, queue);
  }
  return queue;
}

/**
 * The lane outside any transaction.
 *
 * A pool gives every statement and every transaction a connection of its own.
 * A single connection has one session for everybody, so a transaction takes it
 * whole: anything else asked of it waits, instead of joining a transaction it
 * was not part of and being rolled back with it.
 */
export class ClientLane implements Lane {
  readonly #client: Connection;
  readonly #queue: Queue | undefined;

  constructor(client: Connection) {
    this.#client = client;
    // `pending` is on a pool and not on a connection.
    this.#queue = "pending" in client ? undefined : queueOf(client);
  }

  async run<T>(task: (connection: Connection) => Promise<T>): Promise<T> {
    if (this.#queue === undefined) return this.#client.withConnection(task);
    this.#refuseReentry();
    return this.#queue.run(() => task(this.#client));
  }

  async transaction<T>(plan: TransactionPlan, body: (lane: Lane) => Promise<T>): Promise<T> {
    if (this.#queue === undefined) {
      return this.#client.withConnection((c) => transact(c, plan, body, true));
    }
    this.#refuseReentry();
    const hold: Hold = { client: this.#client, open: true, outer: holds.get() };
    return this.#queue.run(async () => {
      try {
        return await holds.run(hold, () => transact(this.#client, plan, body, false));
      } finally {
        hold.open = false;
      }
    });
  }

  /** Waiting for a transaction from inside it would never end. */
  #refuseReentry(): void {
    for (let hold = holds.get(); hold !== undefined; hold = hold.outer) {
      if (hold.open && hold.client === this.#client) {
        throw new Error(
          "`db` was used inside its own transaction, on a client that is one connection. " +
            "Use the `tx` the callback receives, or connect with `pool: true`.",
        );
      }
    }
  }
}

async function transact<T>(
  connection: Connection,
  plan: TransactionPlan,
  body: (lane: Lane) => Promise<T>,
  pooled: boolean,
): Promise<T> {
  const queue = new Queue();
  let open = true;
  let failure: unknown;
  const lane: Lane = {
    async run(task) {
      // The connection may already be serving someone else.
      if (!open) throw new Error("this transaction has already finished");
      return queue.run(async () => {
        try {
          return await task(connection);
        } catch (error) {
          // Only what the server refused; a value that could not be sent never
          // reached it.
          if ((error as { backendCode?: string }).backendCode !== undefined) failure ??= error;
          throw error;
        }
      });
    },
    recovered() {
      failure = undefined;
    },
  };
  await connection.execute(plan.begin);
  try {
    const result = await body(lane);
    open = false;
    // Queued, so statements nobody awaited still finish inside the transaction.
    await queue.run(async () => {
      // Asked to COMMIT, the backend would roll back and report success.
      if (plan.abortsOnError && failure !== undefined) {
        throw new Error(
          "the transaction was rolled back: a statement in it failed, and the error was caught. " +
            "Run a statement that may fail in a nested tx.transaction().",
          { cause: failure },
        );
      }
      await connection.execute("COMMIT");
    });
    return result;
  } catch (error) {
    open = false;
    try {
      await queue.run(() => connection.execute("ROLLBACK"));
    } catch {
      // The first failure is the one to report. A pooled connection whose
      // state is unknown must not reach the next borrower.
      if (pooled) await connection.close().catch(() => {});
    }
    throw error;
  }
}

/** Runs `body` inside a savepoint. */
export async function savepoint<T>(lane: Lane, depth: number, body: () => Promise<T>): Promise<T> {
  const name = `sp${depth}`;
  await lane.run((c) => c.execute(`SAVEPOINT ${name}`));
  try {
    const result = await body();
    await lane.run((c) => c.execute(`RELEASE SAVEPOINT ${name}`));
    return result;
  } catch (error) {
    try {
      await lane.run((c) => c.execute(`ROLLBACK TO SAVEPOINT ${name}`));
      lane.recovered?.();
    } catch {
      // The first failure is the one to report.
    }
    throw error;
  }
}
