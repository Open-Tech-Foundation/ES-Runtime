// `runtime:wasi` — WASI preview 1 (`wasi_snapshot_preview1`).
//
// Enough of the ABI to run what the `wasm32-wasip1` toolchains emit: arguments,
// environment, clocks, randomness, stdio, process exit, and — when the embedder
// grants a directory — the filesystem.
//
// ## No ambient authority (D5)
//
// Unlike Node's `node:wasi`, arguments and environment come **only** from what
// the caller passes to the constructor. There is no path by which a guest module
// reads the host's real environment through this module, so no capability is
// needed to construct one and none is silently inherited. An embedder that wants
// to forward the real environment does so explicitly, having already gone
// through the `Env`-gated `runtime:process`.
//
// ## Filesystem
//
// A guest sees only what `preopens` maps in — WASI's own model, and the reason
// its file calls are all relative to a directory fd. Reaching a file passes
// three checks: the preopen must contain it, the host op must hold the
// `FileRead`/`FileWrite` capability, and the root jail must contain it
// (DECISIONS D25). All three are enforced in Rust (D272): each preopen is a
// directory the provider pins as a jail of its own, so a path — `..` and links
// included — resolves beneath it or not at all. The descriptor table, the
// rights and the structs live there too.
//
// What stays here is the module's memory: an op cannot borrow it (D228), so
// this copies a path or an iovec out, calls the op, and copies the answer back.
// Nothing here builds a host path or lays out a struct.
//
// Every preview-1 import is defined regardless of what is available: a missing
// import is a `LinkError` at instantiation, which would fail a program that
// merely links a symbol without ever calling it.

const ERRNO = {
  SUCCESS: 0,
  FAULT: 21,
  INVAL: 28,
  NOSYS: 52,
  NOTCAPABLE: 76,
};

/// WASI clock ids.
const CLOCK_REALTIME = 0;
const CLOCK_MONOTONIC = 1;

/// `path_open` flags and rights that make an open a write, and so pick the
/// `FileWrite`-gated op. The op applies the same rule and refuses the other's
/// work, so a mismatch here fails closed.
const OFLAGS_CREAT = 1 << 0;
const OFLAGS_DIRECTORY = 1 << 1;
const OFLAGS_TRUNC = 1 << 3;
const RIGHT_FD_WRITE = 1n << 6n;
const RIGHT_FD_ALLOCATE = 1n << 8n;

/// A 64-bit argument as the BigInt an op takes. A guest passes `i64`s as
/// BigInts already; anything else a caller hands in is read as zero rather
/// than thrown on, so a bad argument is an errno like any other.
const big = (v) => {
  if (typeof v === "bigint") return v;
  return Number.isSafeInteger(v) ? BigInt(v) : 0n;
};

/// Thrown by `proc_exit` and unwound to `start`/`initialize`, which report the
/// code. A WASI `_start` returning normally is exit status 0, and calling
/// `proc_exit` is the other normal way to finish — neither is an error here.
class ExitStatus extends Error {
  constructor(code) {
    super(`WASI program exited with status ${code}`);
    this.name = "ExitStatus";
    this.code = code;
  }
}

const encoder = new TextEncoder();
const decoder = new TextDecoder();

/// Line-buffers bytes written to a stdio fd and forwards complete lines to the
/// console. WASI writes raw bytes with its own newlines, while the console sink
/// is line-oriented, so buffering is what keeps a `print("a"); print("b\n")` from
/// becoming two lines.
class LineWriter {
  #emit;
  #buffered = "";

  constructor(emit) {
    this.#emit = emit;
  }

  write(bytes) {
    // `stream: true` so a multi-byte character split across two writes is not
    // mangled into replacement characters.
    this.#buffered += decoder.decode(bytes, { stream: true });
    let newline;
    while ((newline = this.#buffered.indexOf("\n")) !== -1) {
      this.#emit(this.#buffered.slice(0, newline));
      this.#buffered = this.#buffered.slice(newline + 1);
    }
  }

  /// Emits anything after the last newline. Called when the program finishes so
  /// a final unterminated write is not swallowed.
  flush() {
    if (this.#buffered !== "") {
      this.#emit(this.#buffered);
      this.#buffered = "";
    }
  }
}

/// A WASI preview 1 instance: build one, hand `getImportObject()` to
/// `WebAssembly.instantiate`, then `start(instance)`.
export class WASI {
  #args;
  #env;
  #memory = null;
  #stdout;
  #stderr;
  /// The host's descriptor table for this instance (D272). Preopens take fds
  /// 3 upward, in insertion order, which is what a guest's libc walks at
  /// startup via `fd_prestat_get` until it gets `EBADF`.
  #ctx;

  /**
   * @param {object} [options]
   * @param {string[]} [options.args] `argv`, including `argv[0]`.
   * @param {Record<string,string>} [options.env] Environment pairs.
   * @param {Record<string,string>} [options.preopens] Guest directory → host
   *   directory. The guest sees only these; everything else is `ENOTCAPABLE`.
   * @param {string} [options.version] Must be `"preview1"` if given.
   */
  constructor(options = {}) {
    const {
      args = [],
      env = {},
      preopens = {},
      version = "preview1",
    } = options ?? {};
    if (version !== "preview1") {
      throw new TypeError(
        `unsupported WASI version ${JSON.stringify(version)} (only "preview1")`,
      );
    }
    if (!Array.isArray(args)) throw new TypeError("args must be an array");
    this.#args = args.map(String);
    this.#env = Object.entries(env).map(([k, v]) => `${k}=${v}`);
    this.#stdout = new LineWriter((line) => console.log(line));
    this.#stderr = new LineWriter((line) => console.error(line));

    this.#ctx = __ops.wasi_create(
      Object.entries(preopens ?? {}).map(([guest, host]) => [String(guest), String(host)]),
    );
  }

  /// Calls a filesystem op for this instance. A throw is the op's capability
  /// gate refusing, which WASI calls `ENOTCAPABLE`; every other failure comes
  /// back as an errno.
  #op(name, ...args) {
    try {
      return __ops[name](this.#ctx, ...args);
    } catch {
      return ERRNO.NOTCAPABLE;
    }
  }

  /// The same, for an op that answers `[errno, result]`.
  #op2(name, ...args) {
    const answer = this.#op(name, ...args);
    return Array.isArray(answer) ? answer : [answer, null];
  }

  /// Copies `(ptr, len)` out of memory: what a path op is given.
  #copy(ptr, len) {
    return this.#bytes().slice(ptr, ptr + len);
  }

  /// Copies `bytes` into memory at `ptr`.
  #put(bytes, ptr) {
    this.#bytes().set(bytes, ptr);
  }

  /// Reads a guest string from `(ptr, len)`.
  #string(ptr, len) {
    return decoder.decode(this.#bytes().subarray(ptr, ptr + len));
  }

  /// The `wasi_snapshot_preview1` import object.
  getImportObject() {
    return { wasi_snapshot_preview1: this.#exports() };
  }

  /// Runs a command module: binds its memory, calls `_start`, and returns the
  /// exit status (0 when `_start` returns without calling `proc_exit`).
  start(instance) {
    this.#bind(instance);
    const start = instance.exports._start;
    if (typeof start !== "function") {
      throw new TypeError("WASI command module does not export _start");
    }
    return this.#run(start);
  }

  /// Runs a reactor module: binds its memory and calls `_initialize` if present,
  /// leaving the instance live for the caller to drive.
  initialize(instance) {
    this.#bind(instance);
    const init = instance.exports._initialize;
    if (init !== undefined && typeof init !== "function") {
      throw new TypeError("_initialize is not a function");
    }
    if (init) this.#run(init);
  }

  #run(fn) {
    try {
      fn();
      return 0;
    } catch (e) {
      if (e instanceof ExitStatus) return e.code;
      throw e;
    } finally {
      // Whatever happened, do not strand buffered output.
      this.#stdout.flush();
      this.#stderr.flush();
    }
  }

  #bind(instance) {
    const memory = instance?.exports?.memory;
    if (!(memory instanceof WebAssembly.Memory)) {
      throw new TypeError("WASI instance does not export its memory");
    }
    this.#memory = memory;
  }

  /// A `DataView` over current memory. Re-read every time: `memory.grow()`
  /// detaches the old `ArrayBuffer`, so a cached view would throw.
  #view() {
    if (this.#memory === null) {
      throw new TypeError("WASI instance memory is not bound yet");
    }
    return new DataView(this.#memory.buffer);
  }

  #bytes() {
    return new Uint8Array(this.#memory.buffer);
  }

  /// Reads a WASI `iovec` array — `(ptr, len)` pairs — into one byte array.
  #gather(iovsPtr, iovsLen) {
    const view = this.#view();
    const memory = this.#bytes();
    const chunks = [];
    let total = 0;
    for (let i = 0; i < iovsLen; i++) {
      const base = iovsPtr + i * 8;
      const ptr = view.getUint32(base, true);
      const len = view.getUint32(base + 4, true);
      chunks.push(memory.subarray(ptr, ptr + len));
      total += len;
    }
    const out = new Uint8Array(total);
    let offset = 0;
    for (const chunk of chunks) {
      out.set(chunk, offset);
      offset += chunk.length;
    }
    return out;
  }

  /// Writes a list of NUL-terminated strings in WASI's two-array layout: a
  /// pointer array and a packed buffer. Shared by `args_get`/`environ_get`.
  #writeStringList(list, pointersPtr, bufferPtr) {
    const view = this.#view();
    const memory = this.#bytes();
    let cursor = bufferPtr;
    for (let i = 0; i < list.length; i++) {
      view.setUint32(pointersPtr + i * 4, cursor, true);
      const encoded = encoder.encode(`${list[i]}\0`);
      memory.set(encoded, cursor);
      cursor += encoded.length;
    }
    return ERRNO.SUCCESS;
  }

  #writeStringListSizes(list, countPtr, sizePtr) {
    const view = this.#view();
    view.setUint32(countPtr, list.length, true);
    const bytes = list.reduce((n, s) => n + encoder.encode(s).length + 1, 0);
    view.setUint32(sizePtr, bytes, true);
    return ERRNO.SUCCESS;
  }

  #exports() {
    // Every preview-1 import is defined, even the unimplemented ones: an absent
    // import is a LinkError at instantiation, which would break a program that
    // merely *links* the symbol without ever calling it.
    const notCapable = () => ERRNO.NOTCAPABLE;
    const noSys = () => ERRNO.NOSYS;

    return {
      // --- arguments and environment (constructor-provided only) ---
      args_get: (argvPtr, argvBufPtr) =>
        this.#writeStringList(this.#args, argvPtr, argvBufPtr),
      args_sizes_get: (argcPtr, argvBufSizePtr) =>
        this.#writeStringListSizes(this.#args, argcPtr, argvBufSizePtr),
      environ_get: (environPtr, environBufPtr) =>
        this.#writeStringList(this.#env, environPtr, environBufPtr),
      environ_sizes_get: (countPtr, bufSizePtr) =>
        this.#writeStringListSizes(this.#env, countPtr, bufSizePtr),

      // --- clocks ---
      clock_res_get: (id, resPtr) => {
        if (id !== CLOCK_REALTIME && id !== CLOCK_MONOTONIC) return ERRNO.INVAL;
        // `performance.now()` is milliseconds with microsecond precision.
        this.#view().setBigUint64(resPtr, 1000n, true);
        return ERRNO.SUCCESS;
      },
      clock_time_get: (id, _precision, timePtr) => {
        let ms;
        if (id === CLOCK_REALTIME) {
          ms = performance.timeOrigin + performance.now();
        } else if (id === CLOCK_MONOTONIC) {
          ms = performance.now();
        } else {
          return ERRNO.INVAL;
        }
        // WASI reports nanoseconds; go through BigInt so the value does not lose
        // precision past 2^53 as a Number would.
        const ns = BigInt(Math.round(ms * 1e6));
        this.#view().setBigUint64(timePtr, ns, true);
        return ERRNO.SUCCESS;
      },

      // --- randomness ---
      random_get: (bufPtr, bufLen) => {
        crypto.getRandomValues(this.#bytes().subarray(bufPtr, bufPtr + bufLen));
        return ERRNO.SUCCESS;
      },

      // --- process ---
      proc_exit: (code) => {
        throw new ExitStatus(code);
      },
      proc_raise: () => ERRNO.NOSYS,
      sched_yield: () => ERRNO.SUCCESS,

      // --- stdio, and files through the host ---
      fd_write: (fd, iovsPtr, iovsLen, nwrittenPtr) => {
        const bytes = this.#gather(iovsPtr, iovsLen);
        let written = bytes.length;
        if (fd === 1) this.#stdout.write(bytes);
        else if (fd === 2) this.#stderr.write(bytes);
        else {
          const [errno, n] = this.#op2("wasi_fd_write", fd, bytes);
          if (errno !== ERRNO.SUCCESS) return errno;
          written = n;
        }
        this.#view().setUint32(nwrittenPtr, written, true);
        return ERRNO.SUCCESS;
      },
      fd_read: (fd, iovsPtr, iovsLen, nreadPtr) => {
        // No stdin source is wired: report a clean end-of-file rather than an
        // error, which is what a reader expects from an empty stream.
        if (fd === 0) {
          this.#view().setUint32(nreadPtr, 0, true);
          return ERRNO.SUCCESS;
        }
        // Fill each iovec in turn, stopping at end of file.
        let total = 0;
        for (let i = 0; i < iovsLen; i++) {
          const view = this.#view();
          const ptr = view.getUint32(iovsPtr + i * 8, true);
          const len = view.getUint32(iovsPtr + i * 8 + 4, true);
          if (len === 0) continue;
          // An iovec past the end of memory is the guest's fault, refused
          // before the host allocates anything for it.
          if (ptr + len > this.#bytes().length) return ERRNO.FAULT;
          const [errno, chunk] = this.#op2("wasi_fd_read", fd, len);
          if (errno !== ERRNO.SUCCESS) return errno;
          if (chunk.length === 0) break;
          this.#put(chunk, ptr);
          total += chunk.length;
          if (chunk.length < len) break; // short read: end of file
        }
        this.#view().setUint32(nreadPtr, total, true);
        return ERRNO.SUCCESS;
      },
      fd_fdstat_get: (fd, statPtr) => {
        const [errno, bytes] = this.#op2("wasi_fd_fdstat_get", fd);
        if (errno === ERRNO.SUCCESS) this.#put(bytes, statPtr);
        return errno;
      },
      fd_close: (fd) => this.#op("wasi_fd_close", fd),
      fd_seek: (fd, offset, whence, newOffsetPtr) => {
        // A 64-bit `filedelta` crosses as a BigInt: a Number is exact only to
        // 2^53 (D251).
        const [errno, pos] = this.#op2("wasi_fd_seek", fd, big(offset), whence);
        if (errno === ERRNO.SUCCESS) this.#view().setBigUint64(newOffsetPtr, pos, true);
        return errno;
      },
      fd_tell: (fd, offsetPtr) => {
        const [errno, pos] = this.#op2("wasi_fd_tell", fd);
        if (errno === ERRNO.SUCCESS) this.#view().setBigUint64(offsetPtr, pos, true);
        return errno;
      },
      fd_fdstat_set_flags: () => ERRNO.SUCCESS,
      fd_sync: () => ERRNO.SUCCESS,
      fd_datasync: () => ERRNO.SUCCESS,

      // --- filesystem: the preopens, resolved and enforced by the host ---
      fd_prestat_get: (fd, prestatPtr) => {
        const [errno, bytes] = this.#op2("wasi_fd_prestat_get", fd);
        if (errno === ERRNO.SUCCESS) this.#put(bytes, prestatPtr);
        return errno;
      },
      fd_prestat_dir_name: (fd, pathPtr, pathLen) => {
        const [errno, name] = this.#op2("wasi_fd_prestat_dir_name", fd);
        if (errno !== ERRNO.SUCCESS) return errno;
        if (name.length > pathLen) return ERRNO.INVAL;
        this.#put(name, pathPtr);
        return ERRNO.SUCCESS;
      },
      path_open: (
        dirFd,
        dirFlags,
        pathPtr,
        pathLen,
        oflags,
        rightsBase,
        rightsInheriting,
        fdflags,
        openedFdPtr,
      ) => {
        const rights = big(rightsBase);
        const writes =
          (oflags & OFLAGS_DIRECTORY) === 0 &&
          ((rights & (RIGHT_FD_WRITE | RIGHT_FD_ALLOCATE)) !== 0n ||
            (oflags & (OFLAGS_CREAT | OFLAGS_TRUNC)) !== 0);
        const [errno, fd] = this.#op2(
          writes ? "wasi_path_open_write" : "wasi_path_open_read",
          dirFd,
          dirFlags,
          this.#copy(pathPtr, pathLen),
          oflags,
          rights,
          big(rightsInheriting),
          fdflags,
        );
        if (errno === ERRNO.SUCCESS) this.#view().setUint32(openedFdPtr, fd, true);
        return errno;
      },
      fd_filestat_get: (fd, bufPtr) => {
        const [errno, bytes] = this.#op2("wasi_fd_filestat_get", fd);
        if (errno === ERRNO.SUCCESS) this.#put(bytes, bufPtr);
        return errno;
      },
      path_filestat_get: (dirFd, flags, pathPtr, pathLen, bufPtr) => {
        const [errno, bytes] = this.#op2(
          "wasi_path_filestat_get",
          dirFd,
          flags,
          this.#copy(pathPtr, pathLen),
        );
        if (errno === ERRNO.SUCCESS) this.#put(bytes, bufPtr);
        return errno;
      },
      fd_readdir: (fd, bufPtr, bufLen, cookie, bufusedPtr) => {
        const [errno, bytes] = this.#op2("wasi_fd_readdir", fd, bufLen, big(cookie));
        if (errno !== ERRNO.SUCCESS) return errno;
        this.#put(bytes, bufPtr);
        this.#view().setUint32(bufusedPtr, bytes.length, true);
        return ERRNO.SUCCESS;
      },
      path_readlink: (dirFd, pathPtr, pathLen, bufPtr, bufLen, bufusedPtr) => {
        const [errno, bytes] = this.#op2(
          "wasi_path_readlink",
          dirFd,
          this.#copy(pathPtr, pathLen),
          bufLen,
        );
        if (errno !== ERRNO.SUCCESS) return errno;
        this.#put(bytes, bufPtr);
        this.#view().setUint32(bufusedPtr, bytes.length, true);
        return ERRNO.SUCCESS;
      },
      path_create_directory: (dirFd, pathPtr, pathLen) =>
        this.#op("wasi_path_create_directory", dirFd, this.#copy(pathPtr, pathLen)),
      path_unlink_file: (dirFd, pathPtr, pathLen) =>
        this.#op("wasi_path_unlink_file", dirFd, this.#copy(pathPtr, pathLen)),
      path_remove_directory: (dirFd, pathPtr, pathLen) =>
        this.#op("wasi_path_remove_directory", dirFd, this.#copy(pathPtr, pathLen)),
      path_rename: (fromFd, fromPtr, fromLen, toFd, toPtr, toLen) =>
        this.#op(
          "wasi_path_rename",
          fromFd,
          this.#copy(fromPtr, fromLen),
          toFd,
          this.#copy(toPtr, toLen),
        ),

      // Not implemented: no host primitive behind them yet.
      fd_advise: () => ERRNO.SUCCESS, // advisory only; ignoring it is conforming
      fd_allocate: notCapable,
      fd_filestat_set_size: notCapable,
      fd_filestat_set_times: notCapable,
      fd_pread: notCapable,
      fd_pwrite: notCapable,
      fd_renumber: notCapable,
      fd_fdstat_set_rights: notCapable,
      path_filestat_set_times: notCapable,
      path_link: notCapable,
      path_symlink: notCapable,

      // --- polling and sockets ---
      poll_oneoff: noSys,
      sock_accept: notCapable,
      sock_recv: notCapable,
      sock_send: notCapable,
      sock_shutdown: notCapable,
    };
  }
}

export default { WASI };
