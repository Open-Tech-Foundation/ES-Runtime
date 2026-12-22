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

/** One queue per connection, shared by every adapter made over it. */
const queues = new WeakMap<Connection, Queue>();

/** A connection taken for a transaction, until it is released. */
export interface Hold {
  readonly connection: Connection;
  release(): Promise<void>;
}

/** Whether the client hands out connections, rather than being one. */
export function isPool(client: Connection): boolean {
  // `pending` is on a pool and not on a connection.
  return "pending" in client;
}

/**
 * Where statements get their connection.
 *
 * A pool lends one to each statement and each transaction. A single connection
 * has one session for everybody, so a transaction takes it whole: anything else
 * waits, instead of joining a transaction it was not part of and being rolled
 * back with it.
 */
export class Source {
  readonly pooled: boolean;
  readonly #client: Connection;
  readonly #queue: Queue | undefined;

  constructor(client: Connection) {
    this.#client = client;
    this.pooled = isPool(client);
    if (!this.pooled) {
      this.#queue = queues.get(client) ?? new Queue();
      queues.set(client, this.#queue);
    }
  }

  run<T>(task: (connection: Connection) => Promise<T>): Promise<T> {
    if (this.#queue === undefined) return this.#client.withConnection(task);
    return this.#queue.run(() => task(this.#client));
  }

  async hold(): Promise<Hold> {
    const taken = Promise.withResolvers<Connection>();
    const released = Promise.withResolvers<void>();
    const held = this.run(async (connection) => {
      taken.resolve(connection);
      await released.promise;
    });
    held.catch(taken.reject);
    return {
      connection: await taken.promise,
      release() {
        released.resolve();
        return held;
      },
    };
  }
}
