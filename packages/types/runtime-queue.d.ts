declare module "runtime:queue" {
  /**
   * A length of time: milliseconds, or a number with a unit — `"500ms"`,
   * `"30s"`, `"5m"`, `"12h"`, `"30d"`.
   */
  export type Duration = number | `${number}${"ms" | "s" | "m" | "h" | "d"}`;

  /** What a payload may hold. Anything JSON would change is refused. */
  export type Json = string | number | boolean | null | readonly Json[] | { readonly [key: string]: Json | undefined };

  /** What a handler is given beside its payload. */
  export interface TaskContext {
    /** The task's id: the same on every try, and never given to another task. */
    readonly id: string;
    readonly name: string;
    /** Which try this is, from 1. */
    readonly attempt: number;
    /** Aborted at the timeout and by `cancel()`. A handler still running 5
     * seconds later has its worker ended. */
    readonly signal: AbortSignal;
    /** Reports how far along the task is, to `get()` and `events()`. Not stored. */
    progress(value: Json): void;
  }

  export interface TaskOptions {
    /** How many more times a failing task is tried. Default `3`. */
    retries?: number;
    /** The wait before a retry: `delay`, doubling each time up to `max`, less a
     * random part of up to half. Default `{ delay: "1s", max: "1h" }`. */
    backoff?: { delay?: Duration; max?: Duration };
    /** How long one try may take. Default `"5m"`. */
    timeout?: Duration;
    /** How many of this task run at once. Default: no limit of its own. */
    concurrency?: number;
    /** At most `max` starts in each period of `per`. Default: no limit. */
    rate?: { max: number; per: Duration };
  }

  /** A task's name, with the type of its payload. */
  export interface Task<Payload = unknown> {
    readonly name: string;
    /** Never present: it carries the type. */
    readonly payload?: Payload;
  }

  export type Handler<Payload> = (payload: Payload, context: TaskContext) => unknown;

  /** Names a handler. The queue's `module` calls this once for each task. */
  export function defineTask<Payload = Json>(name: string, handler: Handler<Payload>): Task<Payload>;
  export function defineTask<Payload = Json>(
    name: string,
    options: TaskOptions,
    handler: Handler<Payload>,
  ): Task<Payload>;

  /** Thrown by a handler for a failure another try cannot fix. */
  export class PermanentError extends Error {}

  export interface AddOptions {
    /** Not before this long from now. */
    delay?: Duration;
    /** Not before this time. Not with `delay`. */
    runAt?: Date | Temporal.Instant | number;
    /** Higher starts first; from -1000 to 1000. Default `0`. */
    priority?: number;
    /** While a task with this key is unfinished, adding another adds nothing. */
    key?: string;
    /** Keeps the key this long after the task succeeds. */
    keepKey?: Duration;
  }

  export interface Added {
    /** The task's id, or that of the task that already has the key. */
    id: string;
    /** `false` when the key was already in use. */
    added: boolean;
  }

  /** One task of an {@link TaskQueue.addMany}. */
  export interface NewTask extends AddOptions {
    task: string | Task;
    payload?: Json;
  }

  export interface TaskError {
    name: string;
    message: string;
    code?: string;
  }

  export interface TaskInfo {
    id: string;
    name: string;
    state: "waiting" | "running" | "failed";
    /** How many tries have started. */
    attempts: number;
    priority: number;
    /** Milliseconds since the epoch, as every time here is. */
    addedAt: number;
    runAt: number;
    key: string | null;
    progress?: Json;
    failedAt?: number;
    /** Why the last try failed. */
    error?: TaskError;
  }

  export interface FailedTask extends TaskInfo {
    state: "failed";
    failedAt: number;
    error: TaskError;
    payload: Json;
  }

  export interface QueueStats {
    /** Tasks waiting, the delayed ones included. */
    waiting: number;
    running: number;
    failed: number;
    /** Whether the whole queue is paused. */
    paused: boolean;
    /** The tasks paused by name. */
    pausedTasks: string[];
  }

  interface EventBase {
    id: string;
    name: string;
    at: number;
  }

  export type QueueEvent =
    | (EventBase & { type: "added"; runAt: number })
    | (EventBase & { type: "started"; attempt: number })
    | (EventBase & { type: "progress"; progress: Json })
    | (EventBase & { type: "done"; attempt: number })
    | (EventBase & { type: "retry"; attempt: number; error: TaskError; runAt: number })
    | (EventBase & { type: "failed"; attempt: number; error: TaskError })
    | (EventBase & { type: "cancelled"; attempt: number });

  /** Where a queue keeps its tasks. */
  export interface QueueStore {
    readonly type: string;
  }

  /** A SQLite file, owned by the one process that serves the queue. */
  export function sqlite(path: string | URL): QueueStore;

  export interface Schedule {
    /** Default: the task's name. Two schedules of one task need two names. */
    name?: string;
    task: string | Task;
    /** Five fields: minute, hour, day of the month, month, day of the week. */
    cron?: string;
    /** The time zone `cron` is read in. Default `"UTC"`. */
    timeZone?: string;
    /** A fixed interval, of at least a second. In place of `cron`. */
    every?: Duration;
    payload?: Json;
    priority?: number;
  }

  export interface ServeOptions {
    store: QueueStore;
    /** The module that calls `defineTask()`, as an absolute URL. Every worker
     * imports it. */
    module: string | URL;
    /** The Unix socket applications connect to: an absolute path. Without one,
     * only this program can use the queue. */
    path?: string;
    /** How many `Worker`s run handlers. Default `"auto"`: one per core, up to 4. */
    workers?: number | "auto";
    /** How many tasks each worker runs at once. Default `10`. */
    concurrency?: number;
    /** What the handlers are granted, beside `imports`. Default `[]`. */
    permissions?: string[];
    /** Each worker's memory ceiling, in megabytes. */
    memory?: number;
    schedules?: Schedule[];
    /** How many tasks may wait. Default `1_000_000`. */
    maxTasks?: number;
    /** How long a failed task is kept. Default `"30d"`. */
    keepFailed?: Duration;
    /** How many are kept at most. Default `10_000`. */
    maxFailed?: number;
    /** Hears of a task that failed for good, and, with `null`, of trouble in
     * the queue itself. Default: `console.error`. */
    onError?: (
      error: Error,
      task: { id: string; name: string; attempts: number; key: string | null } | null,
    ) => void;
  }

  export interface ConnectOptions {
    path: string;
    /** How long to wait for an answer. Default `"30s"`. */
    timeout?: Duration;
  }

  export class TaskQueue implements AsyncDisposable {
    protected constructor();
    /** Serves a queue from this process. */
    static serve(options: ServeOptions): Promise<QueueServer>;
    /** Connects to a queue another process serves. */
    static connect(options: ConnectOptions): Promise<TaskQueue>;

    /** Adds a task. Resolves once it is on disk. */
    add<Payload>(task: Task<Payload>, payload: Payload, options?: AddOptions): Promise<Added>;
    add(task: string, payload?: Json, options?: AddOptions): Promise<Added>;
    /** Adds up to 1,000 tasks, all of them or none. */
    addMany(tasks: readonly NewTask[]): Promise<Added[]>;
    /** An unfinished or failed task, or `null`. */
    get(id: string): Promise<TaskInfo | null>;
    /** Stops a task that waits or runs. `false` when there is none to stop. */
    cancel(id: string): Promise<boolean>;
    /** Puts a failed task back, with all its tries. */
    retry(id: string): Promise<boolean>;
    /** Forgets a failed task. */
    discard(id: string): Promise<boolean>;
    /** Failed tasks, the latest first. `before` is the id to go on from. */
    failed(options?: { limit?: number; before?: string }): Promise<FailedTask[]>;
    stats(): Promise<QueueStats>;
    /** Starts no more tasks, or none of one name. Kept across restarts. */
    pause(task?: string | Task): Promise<void>;
    resume(task?: string | Task): Promise<void>;
    /** What happens from now on, until the loop is left. */
    events(): AsyncGenerator<QueueEvent, void, undefined>;
    close(): Promise<void>;
    [Symbol.asyncDispose](): Promise<void>;
  }

  /** The queue this process serves. */
  export class QueueServer extends TaskQueue {
    protected constructor();
    /** Takes no more tasks, gives the running ones `grace` (default `"10s"`) to
     * finish, and closes. What has not finished runs again next time. */
    stop(options?: { grace?: Duration }): Promise<void>;
  }

  export class QueueError extends Error {
    readonly code: (typeof QueueErrorCode)[keyof typeof QueueErrorCode];
  }

  export const QueueErrorCode: Readonly<{
    UnknownTask: "ERR_QUEUE_UNKNOWN_TASK";
    PayloadTooLarge: "ERR_QUEUE_PAYLOAD_TOO_LARGE";
    Full: "ERR_QUEUE_FULL";
    Locked: "ERR_QUEUE_LOCKED";
    Format: "ERR_QUEUE_FORMAT";
    Storage: "ERR_QUEUE_STORAGE";
    Unavailable: "ERR_QUEUE_UNAVAILABLE";
    ConnectionLost: "ERR_QUEUE_CONNECTION_LOST";
    Stopped: "ERR_QUEUE_STOPPED";
    KeyInUse: "ERR_QUEUE_KEY_IN_USE";
    Protocol: "ERR_QUEUE_PROTOCOL";
    Timeout: "ERR_QUEUE_TIMEOUT";
    Cancelled: "ERR_QUEUE_CANCELLED";
    WorkerLost: "ERR_QUEUE_WORKER_LOST";
    Interrupted: "ERR_QUEUE_INTERRUPTED";
  }>;
}
