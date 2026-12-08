// runtime:system — child processes (DECISIONS D37). An ES module backed by ops
// gated on Capability::Run, the grant that starts a program *outside* every
// confinement this runtime applies: no capability check, no filesystem jail, no
// execution deadline reaches a child.
//
// The shape is `Deno.Command` (a command you describe, then either `output()`
// or `spawn()`), carried on web streams like the rest of this runtime — so a
// child's stdout is a ReadableStream you can hand straight to `new Response()`,
// and a request body is something you can pipe straight into its stdin.
//
// Three deliberate differences from Node/Deno/Bun:
//
//   * No shell. There is no `exec`, no `shell: true`, no template form. A
//     command is a program plus an argv, so a guest-supplied argument is data —
//     never a second command.
//   * No inherited environment. A child gets exactly the `env` you pass. To
//     inherit, ask for it (`inheritEnv: true`), which additionally needs the Env
//     capability — so Run alone cannot hand the host's secrets to a child.
//   * `output()` is bounded. A child that writes without end hits `maxBuffer`
//     and is killed, rather than growing the server's heap until it dies.

const ops = __ops;
const encoder = new TextEncoder();

// A Secret from runtime:process (a masked env value). It stringifies to
// "[redacted]", so passing one to a child unnoticed would send the child the
// literal mask; the symbol-keyed getter is how a deliberate reader gets the
// real value (see the note in process.js).
const SECRET_VALUE = Symbol.for("runtime.secret.value");

const STDIO_MODES = ["piped", "inherit", "null"];
// 16 MiB. Node caps `exec` at 1 MiB, Deno does not cap at all; a server runtime
// wants a limit that is generous for real output and still a limit.
const DEFAULT_MAX_BUFFER = 16 * 1024 * 1024;

// The signals `kill()` and `killSignal` take: the runtime's table
// (`Signal::from_name`). Checked when a command is built, so a misspelt name
// fails there — not when a timeout fires and nothing is signalled.
const KILL_SIGNALS = new Set([
  "SIGINT",
  "SIGTERM",
  "SIGHUP",
  "SIGUSR1",
  "SIGUSR2",
  "SIGBREAK",
  "SIGKILL",
  "SIGQUIT",
]);

// The longest delay a timer keeps (2^31 - 1 ms, about 24.8 days); past it
// `setTimeout` fires at once.
const MAX_TIMEOUT = 2 ** 31 - 1;

// How long a child stopped by a timeout, an abort or `maxBuffer` has to exit
// after `killSignal` before it is sent SIGKILL. A child may trap SIGTERM to
// shut down cleanly; one that ignores it must not keep `output()` waiting.
const KILL_GRACE_MS = 2000;

function fail(message, code) {
  const err = new Error(message);
  if (code !== undefined) err.code = code;
  return err;
}

// ---- option normalization --------------------------------------------------

function checkProgram(program) {
  if (typeof program !== "string" || program.length === 0) {
    throw new TypeError("a command needs a program name");
  }
  return program;
}

// Arguments reach the child verbatim. Primitives are coerced (a port number is
// an argument like any other); anything else is a mistake worth naming, since
// "[object Object]" as an argument is never what was meant.
function checkArgs(args) {
  if (args === undefined) return [];
  if (!Array.isArray(args)) throw new TypeError("args must be an array");
  return args.map((arg, i) => {
    const type = typeof arg;
    if (type === "string") return arg;
    if (type === "number" || type === "bigint" || type === "boolean") return String(arg);
    throw new TypeError(`args[${i}] must be a string, number, or boolean`);
  });
}

function checkCwd(cwd) {
  if (cwd === undefined || cwd === null) return "";
  if (cwd instanceof URL || (typeof cwd === "string" && cwd.startsWith("file://"))) {
    const url = cwd instanceof URL ? cwd : new URL(cwd);
    if (url.protocol !== "file:") throw new TypeError(`cwd expects a file: URL, got ${url.protocol}`);
    let path = decodeURIComponent(url.pathname);
    if (/^\/[A-Za-z]:/.test(path)) path = path.slice(1); // Windows drive: /C:/x -> C:/x
    return path;
  }
  if (typeof cwd !== "string") throw new TypeError("cwd must be a string or a file: URL");
  return cwd;
}

// The child's complete environment, as the [name, value] pairs the op takes.
// `inheritEnv` reads the host environment through the Env-gated op, so a runtime
// granted Run but not Env cannot inherit — it throws where it would have leaked.
//
// On Windows a key names the inherited variable whatever its case (D195), so
// `{ PATH: undefined }` removes the inherited `Path` rather than missing it
// and letting it through, and `{ PATH: "…" }` replaces it under its own
// spelling rather than handing the child two.
// Asked on first use, not at import: importing a `runtime:` module does
// nothing but define it.
let envNamesIgnoreCase;
function checkEnv(env, inheritEnv) {
  const pairs = inheritEnv ? ops.process_env() : [];
  if (env === undefined || env === null) return pairs;
  if (typeof env !== "object") throw new TypeError("env must be an object");
  const merged = new Map(pairs);
  envNamesIgnoreCase ??= ops.process_platform() === "windows";
  const nameOf = (key) => {
    if (!envNamesIgnoreCase || merged.has(key)) return key;
    const upper = key.toUpperCase();
    for (const name of merged.keys()) if (name.toUpperCase() === upper) return name;
    return key;
  };
  for (const [key, value] of Object.entries(env)) {
    if (value === undefined) {
      merged.delete(nameOf(key)); // an explicit undefined removes an inherited key
      continue;
    }
    merged.set(nameOf(key), unwrapSecret(key, value));
  }
  return [...merged];
}

function unwrapSecret(key, value) {
  if (value !== null && typeof value === "object" && SECRET_VALUE in value) {
    return value[SECRET_VALUE];
  }
  if (typeof value !== "string") {
    throw new TypeError(`env.${key} must be a string`);
  }
  return value;
}

// A stdio channel is a mode name; `stdin` also accepts a body to feed the child
// (a string, bytes, Blob, Response, or ReadableStream), which is the same
// "any web body" input `runtime:fs` write() takes.
function checkStdio(name, value, fallback) {
  if (value === undefined) return fallback;
  if (typeof value === "string") {
    if (!STDIO_MODES.includes(value)) {
      throw new TypeError(`${name} must be one of ${STDIO_MODES.join(", ")}`);
    }
    return value;
  }
  throw new TypeError(`${name} must be one of ${STDIO_MODES.join(", ")}`);
}

function isMode(value) {
  return typeof value === "string" && STDIO_MODES.includes(value);
}

function isInput(value) {
  return (
    typeof value === "string" ||
    value instanceof Uint8Array ||
    ArrayBuffer.isView(value) ||
    value instanceof ArrayBuffer ||
    value instanceof Blob ||
    value instanceof Response ||
    value instanceof ReadableStream
  );
}

// Normalizes any accepted stdin input to a ReadableStream of bytes.
function inputStream(input) {
  if (input instanceof ReadableStream) return input;
  if (input instanceof Blob) return input.stream();
  if (input instanceof Response) return input.body ?? emptyStream();
  const bytes =
    typeof input === "string"
      ? encoder.encode(input)
      : input instanceof Uint8Array
        ? input
        : ArrayBuffer.isView(input)
          ? new Uint8Array(input.buffer, input.byteOffset, input.byteLength)
          : new Uint8Array(input);
  return new ReadableStream({
    start(controller) {
      if (bytes.byteLength > 0) controller.enqueue(bytes);
      controller.close();
    },
  });
}

function emptyStream() {
  return new ReadableStream({
    start(controller) {
      controller.close();
    },
  });
}

function toBytes(chunk) {
  if (chunk instanceof Uint8Array) return chunk;
  if (typeof chunk === "string") return encoder.encode(chunk);
  if (ArrayBuffer.isView(chunk)) return new Uint8Array(chunk.buffer, chunk.byteOffset, chunk.byteLength);
  if (chunk instanceof ArrayBuffer) return new Uint8Array(chunk);
  throw new TypeError("a stdin write expects a string, ArrayBuffer, or ArrayBufferView");
}

function concat(chunks, total) {
  const out = new Uint8Array(total);
  let at = 0;
  for (const chunk of chunks) {
    out.set(chunk, at);
    at += chunk.byteLength;
  }
  return out;
}

// ---- the running child -----------------------------------------------------

// `Command.spawn` claims the child's stdin when it is feeding a body in. A
// module-scoped symbol rather than a public name: the two classes need one
// word between them, and everything else about a ChildProcess is private.
const TAKE_STDIN = Symbol("takeStdin");
// How `Command` learns that a child it is timing has exited, so it can give up
// the timer and the listener: a finished child leaves nothing behind.
const ON_EXIT = Symbol("onExit");

// A spawned process. Its streams are the web ones: `stdout`/`stderr` are pulled
// from the host chunk by chunk (real backpressure — a child that outruns its
// reader is stopped by a full pipe, not by buffering), `stdin` is a
// WritableStream whose close() is the child's EOF.
class ChildProcess {
  #id;
  #killSignal;
  #exited;
  #released;
  #status;
  #modes;
  #openStreams;
  #streams;
  #stdinTaken;
  #onExit;

  constructor(id, pid, options) {
    this.#id = id;
    this.pid = pid;
    this.#killSignal = options.killSignal;
    // Released to the host once the child has exited *and* nothing can still be
    // read from it. Releasing earlier would kill a live child; never releasing
    // would keep its pipes for the lifetime of the process.
    this.#exited = false;
    this.#released = false;
    this.#status = null;
    this.#modes = { stdin: options.stdin, stdout: options.stdout, stderr: options.stderr };
    // Every piped output channel must finish before the child is released, even
    // one nobody ever reads — releasing it would throw away output the guest
    // can still ask for. (Node's `exit`-before-`close` is exactly this bug.)
    this.#openStreams = [options.stdout, options.stderr].filter((m) => m === "piped").length;
    this.#streams = { stdin: null, stdout: null, stderr: null };
    // Set when a body given as `stdin` has taken the writable over.
    this.#stdinTaken = false;
    this.#onExit = [];
  }

  // The streams are built on first use, not at spawn. A ReadableStream starts
  // pulling as soon as it exists, and an eager pull is a pending host op: it
  // would keep the whole program alive waiting for output from a child the
  // caller never intended to read.
  get stdin() {
    if (this.#modes.stdin !== "piped" || this.#stdinTaken) return null;
    this.#streams.stdin ??= this.#writable();
    return this.#streams.stdin;
  }

  get stdout() {
    return this.#output("stdout");
  }

  get stderr() {
    return this.#output("stderr");
  }

  #output(which) {
    if (this.#modes[which] !== "piped") return null;
    this.#streams[which] ??= this.#readable(which);
    return this.#streams[which];
  }

  // Resolves when the child exits. Reading it is what keeps the program alive
  // until then: a pending host op is pending work, so the runtime keeps
  // ticking. A child nobody waits on holds nothing open — spawn it, ignore it,
  // and the program can still exit (it is killed on the way out).
  get status() {
    if (this.#status === null) {
      const exited = () => {
        for (const fn of this.#onExit.splice(0)) fn();
      };
      this.#status = ops.system_wait(this.#id).then((status) => {
        this.#exited = true;
        this.#maybeRelease();
        exited();
        return status;
      });
      this.#status.catch(exited);
    }
    return this.#status;
  }

  // Sends `signal` (default SIGTERM). Signalling a child that has already
  // exited is a no-op, not an error — the race is unavoidable for the caller.
  //
  // Only this child is signalled. A child that spawned its own children does
  // not pass it on, so grandchildren can outlive a kill.
  kill(signal = this.#killSignal) {
    // Already exited *and* reaped: the handle has been given back, so there is
    // nothing left to signal. This is the no-op the contract above promises —
    // without the guard it became `ERR_FOREIGN_HANDLE`, which is the right
    // answer to naming someone else's child and the wrong one to naming your
    // own after it finished.
    if (this.#released) return Promise.resolve();
    return ops.system_kill(this.#id, signal);
  }

  // Strictly on demand: `highWaterMark: 0` means a read is only ever in flight
  // because somebody is waiting for it.
  //
  // The default of 1 makes a stream read one chunk *ahead* — so after a caller
  // takes the chunk it wanted, a `system_read` is left outstanding on a child
  // that may have nothing more to say. That read is pending host work, and
  // pending host work is what keeps the runtime ticking: a program that read
  // one line of a child's output, printed its summary and returned would then
  // never exit. Zero is also the honest queue depth for a pipe, whose
  // backpressure is the pipe itself.
  #readable(which) {
    const self = this;
    return new ReadableStream(
      {
        async pull(controller) {
          const chunk = await ops.system_read(self.#id, which);
          if (chunk === null) {
            controller.close();
            self.#streamDone();
          } else {
            controller.enqueue(chunk);
          }
        },
        cancel() {
          self.#streamDone();
        },
      },
      { highWaterMark: 0 },
    );
  }

  #writable() {
    const self = this;
    return new WritableStream({
      async write(chunk) {
        await ops.system_write(self.#id, toBytes(chunk));
      },
      // Closing the stdin of a child that has already been reaped is the same
      // no-op as signalling one: its pipes went with it.
      close() {
        if (self.#released) return undefined;
        return ops.system_stdin_close(self.#id);
      },
      abort() {
        if (self.#released) return undefined;
        return ops.system_stdin_close(self.#id);
      },
    });
  }

  #streamDone() {
    this.#openStreams -= 1;
    this.#maybeRelease();
  }

  // See TAKE_STDIN: `Command.spawn` is writing the body it was given, so the
  // caller's `stdin` is spent.
  [TAKE_STDIN]() {
    this.#stdinTaken = true;
  }

  [ON_EXIT](fn) {
    this.#onExit.push(fn);
  }

  #maybeRelease() {
    if (this.#released || !this.#exited || this.#openStreams > 0) return;
    this.#released = true;
    ops.system_close(this.#id);
  }

}

// `await using child = await cmd.spawn()` — kill the child and reap it when the
// scope ends, however it ends. Defined conditionally: explicit resource
// management is recent, and a runtime whose engine predates it should still
// load this module.
if (typeof Symbol.asyncDispose === "symbol") {
  ChildProcess.prototype[Symbol.asyncDispose] = async function dispose() {
    await this.kill().catch(() => {});
    await this.status.catch(() => {});
  };
}

// ---- the command -----------------------------------------------------------

const COMMAND_OPTIONS = new Set([
  "args",
  "cwd",
  "env",
  "inheritEnv",
  "stdin",
  "stdout",
  "stderr",
  "killSignal",
  "maxBuffer",
  "signal",
  "timeout",
]);

class Command {
  #program;
  #args;
  #cwd;
  #env;
  #input;
  #stdin;
  #stdout;
  #stderr;
  #killSignal;
  #maxBuffer;
  #signal;
  #timeout;

  constructor(program, options = {}) {
    // `new Command("ls", ["-l"])` is Node's `spawn(cmd, args)` shape. An array
    // is an object, so it read as options with no `args`, and the child ran
    // bare — wrong output and a lying exit code, with nothing said.
    if (Array.isArray(options)) {
      throw new TypeError(
        'Command arguments go in the options object: new Command(program, { args: [...] })',
      );
    }
    if (options === null || typeof options !== "object") {
      throw new TypeError("command options must be an object");
    }
    // Any key not read here would be dropped the same way (`argv`, `arg`).
    for (const key of Object.keys(options)) {
      if (!COMMAND_OPTIONS.has(key)) {
        throw new TypeError(`unknown command option "${key}"`);
      }
    }
    this.#program = checkProgram(program);
    this.#args = checkArgs(options.args);
    this.#cwd = checkCwd(options.cwd);
    this.#env = checkEnv(options.env, options.inheritEnv === true);
    // stdin also accepts a body; keep it aside and pipe it in after spawning.
    // A mode name wins over the body reading, so the three mode strings are not
    // usable as literal input — pass those as bytes if you really mean them.
    this.#input = isMode(options.stdin) || !isInput(options.stdin) ? null : options.stdin;
    this.#stdin = this.#input ? "piped" : checkStdio("stdin", options.stdin, "null");
    this.#stdout = checkStdio("stdout", options.stdout, "piped");
    this.#stderr = checkStdio("stderr", options.stderr, "piped");
    this.#killSignal = checkKillSignal(options.killSignal);
    this.#maxBuffer = checkMaxBuffer(options.maxBuffer);
    this.#signal = checkSignal(options.signal);
    this.#timeout = checkTimeout(options.timeout);
  }

  // Starts the child and resolves once it is running. Async — unlike Deno's
  // sync spawn() — because the host seam is: a failure to *start* (no such
  // program, permission denied) belongs to this call, not to a stream or a
  // status settled later.
  async spawn() {
    return (await this.#start()).child;
  }

  // The child, and what stops it. Each run has its own deadline, counted from
  // its own start: a command built early or run twice still gives each child
  // the whole `timeout`.
  async #start() {
    this.#signal?.throwIfAborted();
    const { id, pid } = await ops.system_spawn({
      program: this.#program,
      args: this.#args,
      cwd: this.#cwd,
      env: this.#env,
      stdin: this.#stdin,
      stdout: this.#stdout,
      stderr: this.#stderr,
    });
    const child = new ChildProcess(id, pid, {
      killSignal: this.#killSignal,
      stdin: this.#stdin,
      stdout: this.#stdout,
      stderr: this.#stderr,
    });
    const stop = stopOn(child, this.#signal, this.#timeout, this.#killSignal);
    if (this.#input) {
      // Feed the given body in, then close stdin. Detached: a child that stops
      // reading (a `head`, a failed filter) breaks the pipe, and that must not
      // reject in the caller's face.
      const sink = child.stdin;
      child[TAKE_STDIN](); // ours to write; the caller's `stdin` is spent
      inputStream(this.#input)
        .pipeTo(sink)
        .catch(() => {});
    }
    return { child, stop };
  }

  // Runs to completion and collects the output: the 90% case. Piped output is
  // read while the child runs — never after it exits — so a child that fills
  // its pipe cannot deadlock against a parent that is waiting for it.
  async output() {
    const { child, stop } = await this.#start();
    const [stdout, stderr, status] = await Promise.all([
      this.#collect(child, child.stdout),
      this.#collect(child, child.stderr),
      child.status,
    ]);
    // An abort races the child's own exit; if it fired, the reason is what the
    // caller asked to hear about, not the exit status that resulted from it.
    stop?.throwIfStopped();
    return { success: status.success, code: status.code, signal: status.signal, stdout, stderr };
  }

  async #collect(child, stream) {
    if (stream === null) return new Uint8Array(0);
    const reader = stream.getReader();
    const chunks = [];
    let total = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      chunks.push(value);
      total += value.byteLength;
      if (total > this.#maxBuffer) {
        // Stop the source of the flood, then say so. Leaving the child running
        // would keep filling a pipe nobody drains.
        terminate(child, this.#killSignal);
        await reader.cancel().catch(() => {});
        throw fail(
          `the child produced more than maxBuffer (${this.#maxBuffer} bytes) of output`,
          "ERR_MAX_BUFFER",
        );
      }
    }
    return concat(chunks, total);
  }
}

function checkSignal(signal) {
  if (signal !== undefined && !(signal instanceof AbortSignal)) {
    throw new TypeError("signal must be an AbortSignal");
  }
  return signal ?? null;
}

function checkTimeout(timeout) {
  if (timeout === undefined) return null;
  if (typeof timeout !== "number" || !(timeout > 0) || !Number.isFinite(timeout)) {
    throw new TypeError("timeout must be a positive, finite number of milliseconds");
  }
  if (timeout > MAX_TIMEOUT) {
    // `setTimeout` would fire at once; leave the option out for no timeout.
    throw new RangeError(`timeout must be at most ${MAX_TIMEOUT} ms`);
  }
  return timeout;
}

function checkKillSignal(name) {
  if (name === undefined) return "SIGTERM";
  if (typeof name !== "string" || !KILL_SIGNALS.has(name)) {
    throw new TypeError(`killSignal must be one of ${[...KILL_SIGNALS].join(", ")}`);
  }
  return name;
}

function checkMaxBuffer(bytes) {
  if (bytes === undefined) return DEFAULT_MAX_BUFFER;
  if (!Number.isSafeInteger(bytes) || bytes < 1) {
    throw new TypeError("maxBuffer must be a positive integer number of bytes");
  }
  return bytes;
}

// Sends `signal`, then SIGKILL if the child is still running `KILL_GRACE_MS`
// later. A `signal` the host refuses goes straight to SIGKILL: a failed kill is
// the difference between stopping a child and waiting on it for ever. The
// grace timer is unreferenced and given up when the child exits.
function terminate(child, signal) {
  const force = () => child.kill("SIGKILL").catch(() => {});
  if (signal === "SIGKILL") {
    force();
    return;
  }
  child.kill(signal).catch(force);
  const timer = setTimeout(force, KILL_GRACE_MS);
  globalThis.__timer_ref(timer, false);
  child[ON_EXIT](() => clearTimeout(timer));
}

// Stops the child (`terminate`) when the caller's signal fires or its timeout passes,
// whichever comes first, and gives both up when the child exits. The timer is
// unreferenced: like a child nobody waits on, it is no reason on its own for
// the program to stay running.
function stopOn(child, signal, timeout, killSignal) {
  if (signal === null && timeout === null) return null;
  let stopped = false;
  let reason;
  let timer = null;
  const release = () => {
    if (timer !== null) clearTimeout(timer);
    signal?.removeEventListener("abort", onAbort);
  };
  const stop = (why) => {
    if (stopped) return;
    stopped = true;
    reason = why;
    release();
    terminate(child, killSignal);
  };
  const onAbort = () => stop(signal.reason);
  if (signal !== null) {
    // It may have fired while the child was starting, when nobody listened.
    if (signal.aborted) onAbort();
    else signal.addEventListener("abort", onAbort, { once: true });
  }
  if (timeout !== null && !stopped) {
    timer = setTimeout(
      () => stop(new DOMException(`the command timed out after ${timeout}ms`, "TimeoutError")),
      timeout,
    );
    globalThis.__timer_ref(timer, false);
  }
  child[ON_EXIT](release);
  return {
    throwIfStopped() {
      if (stopped) throw reason;
    },
  };
}

export { Command, ChildProcess };
export default { Command, ChildProcess };
