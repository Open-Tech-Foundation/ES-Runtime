//! The host side of `runtime:wasi` (DECISIONS D34, D36, D251, D272): WASI
//! preview 1's descriptors, paths, rights and structs.
//!
//! # Why this is Rust
//!
//! A WASI file access passes three checks: the preopen, the capability, the
//! root jail. The preopen used to be checked in `wasi.js`, by joining strings;
//! the host then resolved links on its own, against the root jail only, and a
//! link in one preopen read and wrote another (review F20). The structs were
//! written by hand there too, and `filestat` was eight bytes off (F21).
//!
//! Here the guest's descriptor table is a table of [`SyncFileSystem`] handles,
//! each preopen a directory handle the provider pins as a jail of its own, so
//! a path resolves beneath its directory or not at all. Each struct is encoded
//! in one function with a test that decodes it at the preview-1 offsets. And
//! the guest never holds a provider handle: its descriptors index a table this
//! agent owns, so a forged number can only miss.
//!
//! # What stays in JavaScript
//!
//! Reading and writing the module's memory. An op cannot borrow the guest's
//! `ArrayBuffer` (D228 keeps the copy: re-entry and `SharedArrayBuffer` races),
//! so `wasi.js` copies a path or an iovec out, calls an op, and copies the
//! result back. It builds no host path and no struct. Clocks, randomness,
//! arguments, the environment, stdio and `proc_exit` stay there too: none of
//! them touches the filesystem.
//!
//! # The op contract
//!
//! Ops never throw for a WASI failure: they answer an errno, alone or as
//! `[errno, result]`. A throw means the op's capability gate refused, which
//! `wasi.js` reports as `ENOTCAPABLE`. Reads, stats and listings need
//! `FileRead`; opens that write and every mutation need `FileWrite`; closing,
//! seeking and describing a descriptor the guest already holds need neither
//! (D251).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use es_runtime_common::{Capability, ErrorCode};
use es_runtime_engine::{Engine, OpDecl, Value};
use es_runtime_providers::{
    DirEntry, FileStat, ProviderError, SyncFd, SyncFileSystem, SyncOpenOptions, SyncWhence,
};

use crate::Result;
use crate::handles::Handles;

/// Preview 1's errno values, as `wasi_snapshot_preview1` numbers them.
pub(crate) mod errno {
    pub const SUCCESS: u16 = 0;
    pub const BADF: u16 = 8;
    pub const EXIST: u16 = 20;
    pub const INVAL: u16 = 28;
    pub const IO: u16 = 29;
    pub const ISDIR: u16 = 31;
    pub const LOOP: u16 = 32;
    pub const ILSEQ: u16 = 25;
    pub const NOENT: u16 = 44;
    pub const NOTDIR: u16 = 54;
    pub const NOTEMPTY: u16 = 55;
    pub const SPIPE: u16 = 70;
    pub const NOTCAPABLE: u16 = 76;
}

/// `filetype`.
mod filetype {
    pub const UNKNOWN: u8 = 0;
    pub const CHARACTER_DEVICE: u8 = 2;
    pub const DIRECTORY: u8 = 3;
    pub const REGULAR_FILE: u8 = 4;
    pub const SYMBOLIC_LINK: u8 = 7;
}

/// `rights`: what a descriptor may do — what it was opened with (D251).
mod rights {
    pub const FD_READ: u64 = 1 << 1;
    pub const FD_SEEK: u64 = 1 << 2;
    pub const FD_TELL: u64 = 1 << 5;
    pub const FD_WRITE: u64 = 1 << 6;
    pub const FD_ALLOCATE: u64 = 1 << 8;
    /// Every right preview 1 defines (bits 0–28): what a directory reports, so
    /// a guest's libc may ask beneath it for whatever its own open needs.
    pub const ALL: u64 = (1 << 29) - 1;
}

/// `oflags`, `fdflags` and `lookupflags`.
const OFLAGS_CREAT: u32 = 1 << 0;
const OFLAGS_DIRECTORY: u32 = 1 << 1;
const OFLAGS_EXCL: u32 = 1 << 2;
const OFLAGS_TRUNC: u32 = 1 << 3;
const FDFLAGS_APPEND: u32 = 1 << 0;
const LOOKUP_SYMLINK_FOLLOW: u32 = 1 << 0;

/// The first descriptor a preopen gets: 0, 1 and 2 are stdio, and every
/// guest libc walks upward from 3 until `EBADF`.
const FIRST_PREOPEN_FD: u32 = 3;

/// The most one `fd_read` reads: a guest-chosen length is never a host
/// allocation larger than this. A short read is the guest's cue to ask again.
const MAX_READ: usize = 16 * 1024 * 1024;

// --- the structs ------------------------------------------------------------
//
// Each is little-endian at the offsets preview 1's witx gives, and each has a
// test below that decodes it field by field.

/// `filestat`, 64 bytes: dev 0, ino 8, filetype 16, nlink 24, size 32,
/// atim 40, mtim 48, ctim 56. The host reports only a modification time, so
/// it stands for all three; `dev`, `ino` and `nlink` are zero rather than
/// invented.
pub(crate) fn encode_filestat(stat: &FileStat) -> Vec<u8> {
    let mut out = vec![0u8; 64];
    out[16] = filetype_of(stat.is_symlink, stat.is_dir, stat.is_file);
    out[32..40].copy_from_slice(&stat.size.to_le_bytes());
    let ns = nanos(stat.mtime_ms);
    for at in [40, 48, 56] {
        out[at..at + 8].copy_from_slice(&ns.to_le_bytes());
    }
    out
}

/// `fdstat`, 24 bytes: filetype 0, flags 2, rights_base 8, rights_inheriting 16.
pub(crate) fn encode_fdstat(kind: u8, base: u64, inheriting: u64) -> Vec<u8> {
    let mut out = vec![0u8; 24];
    out[0] = kind;
    out[8..16].copy_from_slice(&base.to_le_bytes());
    out[16..24].copy_from_slice(&inheriting.to_le_bytes());
    out
}

/// `prestat`, 8 bytes: the tag (0, a directory) and the name's length.
pub(crate) fn encode_prestat(name_len: usize) -> Vec<u8> {
    let mut out = vec![0u8; 8];
    out[4..8].copy_from_slice(&(name_len as u32).to_le_bytes());
    out
}

/// Directory entries from `cookie` on, packed into at most `room` bytes: a
/// 24-byte `dirent` (next cookie 0, inode 8, name length 16, filetype 20)
/// then the name. A record that does not fit is cut at `room` rather than
/// dropped — WASI reads a full buffer as "there is more", and the guest asks
/// again with a larger one.
pub(crate) fn encode_dirents(entries: &[DirEntry], cookie: u64, room: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let start = usize::try_from(cookie).unwrap_or(usize::MAX);
    for (index, entry) in entries.iter().enumerate().skip(start) {
        if out.len() >= room {
            break;
        }
        let name = entry.name.as_bytes();
        let mut record = Vec::with_capacity(24 + name.len());
        record.extend_from_slice(&(index as u64 + 1).to_le_bytes());
        record.extend_from_slice(&0u64.to_le_bytes());
        record.extend_from_slice(&(name.len() as u32).to_le_bytes());
        record.push(filetype_of(entry.is_symlink, entry.is_dir, entry.is_file));
        record.extend_from_slice(&[0; 3]);
        record.extend_from_slice(name);
        let fits = room - out.len();
        out.extend_from_slice(&record[..record.len().min(fits)]);
    }
    out
}

/// A link first: its target's type is what a follow would find, and the
/// guest that wants that asks with `SYMLINK_FOLLOW`.
fn filetype_of(is_symlink: bool, is_dir: bool, is_file: bool) -> u8 {
    if is_symlink {
        filetype::SYMBOLIC_LINK
    } else if is_dir {
        filetype::DIRECTORY
    } else if is_file {
        filetype::REGULAR_FILE
    } else {
        filetype::UNKNOWN
    }
}

/// Milliseconds to nanoseconds, the whole milliseconds in integers: a
/// present-day time in nanoseconds is past 2^53, where a double would round it.
fn nanos(ms: Option<f64>) -> u64 {
    match ms {
        Some(ms) if ms.is_finite() && ms > 0.0 => {
            let whole = ms.trunc() as u64;
            let part = (ms.fract() * 1_000_000.0).round() as u64;
            whole.saturating_mul(1_000_000).saturating_add(part)
        }
        _ => 0,
    }
}

/// The errno for a provider failure, by its code — never by its message.
pub(crate) fn errno_of(e: &ProviderError) -> u16 {
    match e.code() {
        Some(
            ErrorCode::JailEscape
            | ErrorCode::CapabilityDenied
            | ErrorCode::PermissionDenied
            | ErrorCode::ForeignHandle,
        ) => errno::NOTCAPABLE,
        Some(ErrorCode::NotFound) => errno::NOENT,
        Some(ErrorCode::AlreadyExists) => errno::EXIST,
        Some(ErrorCode::NotDirectory) => errno::NOTDIR,
        Some(ErrorCode::IsDirectory) => errno::ISDIR,
        Some(ErrorCode::DirectoryNotEmpty) => errno::NOTEMPTY,
        Some(ErrorCode::InvalidPath | ErrorCode::InvalidArgument) => errno::INVAL,
        _ => errno::IO,
    }
}

// --- the descriptor table ---------------------------------------------------

enum Entry {
    /// A directory the constructor mapped in. Pinned the first time a call
    /// that holds a filesystem capability uses it: constructing a `WASI`
    /// needs no capability (D34), so it must not touch the filesystem.
    Preopen {
        guest: String,
        host: String,
        dir: Option<SyncFd>,
    },
    /// A directory opened beneath another: a boundary of its own.
    Dir {
        dir: SyncFd,
    },
    File {
        fd: SyncFd,
        rights: u64,
    },
}

/// One `WASI` instance's descriptors.
struct Ctx {
    fds: BTreeMap<u32, Entry>,
    next: u32,
}

impl Ctx {
    fn new(preopens: Vec<(String, String)>) -> Ctx {
        let mut fds = BTreeMap::new();
        let mut next = FIRST_PREOPEN_FD;
        for (guest, host) in preopens {
            fds.insert(
                next,
                Entry::Preopen {
                    guest,
                    host,
                    dir: None,
                },
            );
            next += 1;
        }
        Ctx { fds, next }
    }

    fn insert(&mut self, entry: Entry) -> u32 {
        let fd = self.next;
        self.next += 1;
        self.fds.insert(fd, entry);
        fd
    }

    /// The provider directory behind `fd`, pinning a preopen on first use.
    fn dir(&mut self, fs: &dyn SyncFileSystem, fd: u32) -> std::result::Result<SyncFd, u16> {
        match self.fds.get_mut(&fd) {
            Some(Entry::Dir { dir }) => Ok(*dir),
            Some(Entry::Preopen { dir: Some(dir), .. }) => Ok(*dir),
            Some(Entry::Preopen { host, dir, .. }) => {
                let options = SyncOpenOptions {
                    read: true,
                    directory: true,
                    ..SyncOpenOptions::default()
                };
                let opened = fs.open(host, options).map_err(|e| errno_of(&e))?;
                *dir = Some(opened);
                Ok(opened)
            }
            Some(Entry::File { .. }) => Err(errno::NOTDIR),
            None => Err(errno::BADF),
        }
    }

    fn file(&self, fd: u32) -> std::result::Result<(SyncFd, u64), u16> {
        match self.fds.get(&fd) {
            Some(Entry::File { fd, rights }) => Ok((*fd, *rights)),
            Some(_) => Err(errno::BADF),
            None => Err(errno::BADF),
        }
    }
}

/// Every instance this agent made. Closing them when the agent ends releases
/// what the guests left open in the shared provider.
struct Table {
    fs: Option<Arc<dyn SyncFileSystem>>,
    ctxs: HashMap<u32, Ctx>,
    next: u32,
    files: Handles,
}

impl Drop for Table {
    fn drop(&mut self) {
        let Some(fs) = &self.fs else { return };
        for ctx in self.ctxs.values() {
            for entry in ctx.fds.values() {
                let held = match entry {
                    Entry::File { fd, .. } | Entry::Dir { dir: fd } => Some(*fd),
                    Entry::Preopen { dir, .. } => *dir,
                };
                if let Some(fd) = held {
                    let _ = fs.close(fd);
                }
            }
        }
    }
}

type Shared = Rc<RefCell<Table>>;

/// An op's answer: an errno alone, or an errno and what it produced.
fn answer(errno: u16) -> Value {
    Value::Number(f64::from(errno))
}

fn answer_with(result: std::result::Result<Value, u16>) -> Value {
    match result {
        Ok(value) => Value::Array(vec![answer(errno::SUCCESS), value]),
        Err(errno) => Value::Array(vec![answer(errno), Value::Null]),
    }
}

fn number(args: &[Value], i: usize) -> f64 {
    args.get(i).and_then(Value::as_number).unwrap_or(0.0)
}

fn u32_arg(args: &[Value], i: usize) -> u32 {
    let n = number(args, i);
    if n.is_finite() && n >= 0.0 && n <= f64::from(u32::MAX) {
        n as u32
    } else {
        u32::MAX
    }
}

fn u64_arg(args: &[Value], i: usize) -> u64 {
    match args.get(i) {
        Some(Value::BigInt(n)) => u64::try_from(*n).unwrap_or(u64::MAX),
        Some(Value::Number(n)) if n.is_finite() && *n >= 0.0 => *n as u64,
        _ => 0,
    }
}

fn i64_arg(args: &[Value], i: usize) -> i64 {
    match args.get(i) {
        Some(Value::BigInt(n)) => i64::try_from(*n).unwrap_or(i64::MAX),
        Some(Value::Number(n)) if n.is_finite() => *n as i64,
        _ => 0,
    }
}

/// A guest path: UTF-8, as preview 1 says strings are. NUL and `\` are
/// refused on every host, so a guest behaves the same on each; `/` separates,
/// and everything else — `..`, links — is the jail's to judge.
fn path_arg(args: &[Value], i: usize) -> std::result::Result<String, u16> {
    let bytes = args.get(i).and_then(Value::as_bytes).unwrap_or_default();
    let path = std::str::from_utf8(bytes).map_err(|_| errno::ILSEQ)?;
    if path.contains('\0') || path.contains('\\') {
        return Err(errno::NOTCAPABLE);
    }
    if path.is_empty() {
        return Err(errno::NOENT);
    }
    Ok(path.to_string())
}

/// What `path_open` asks of the host: a write if it writes, creates or
/// truncates. The two opens carry different gates, so `wasi.js` picks one by
/// the same rule and each refuses the other's work.
///
/// A directory is opened to resolve beneath, never written as a stream, so
/// its open is a read whatever rights it asks for: a libc asks a directory for
/// every right it may later want beneath it.
fn open_writes(oflags: u32, rights_base: u64) -> bool {
    if oflags & OFLAGS_DIRECTORY != 0 {
        return false;
    }
    rights_base & (rights::FD_WRITE | rights::FD_ALLOCATE) != 0
        || oflags & (OFLAGS_CREAT | OFLAGS_TRUNC) != 0
}

/// Registers the WASI host ops.
pub(crate) fn install(
    engine: &mut dyn Engine,
    fs: Option<Arc<dyn SyncFileSystem>>,
    inventory: &crate::handles::Inventory,
) -> Result<()> {
    let table: Shared = Rc::new(RefCell::new(Table {
        fs,
        ctxs: HashMap::new(),
        next: 1,
        files: inventory.track(Handles::new("file descriptor")),
    }));

    // Runs `f` against the instance `ctx` with the provider, or answers why not.
    fn with<T>(
        table: &Shared,
        args: &[Value],
        f: impl FnOnce(&mut Ctx, &dyn SyncFileSystem, &Handles) -> std::result::Result<T, u16>,
    ) -> std::result::Result<T, u16> {
        let mut table = table.borrow_mut();
        let Table {
            fs, ctxs, files, ..
        } = &mut *table;
        let Some(fs) = fs.clone() else {
            return Err(errno::NOTCAPABLE);
        };
        let ctx = ctxs.get_mut(&u32_arg(args, 0)).ok_or(errno::BADF)?;
        f(ctx, fs.as_ref(), files)
    }

    // Runs `f` against the instance alone, for calls that touch no file.
    fn with_ctx<T>(
        table: &Shared,
        args: &[Value],
        f: impl FnOnce(&mut Ctx) -> std::result::Result<T, u16>,
    ) -> std::result::Result<T, u16> {
        let mut table = table.borrow_mut();
        let ctx = table.ctxs.get_mut(&u32_arg(args, 0)).ok_or(errno::BADF)?;
        f(ctx)
    }

    let t = table.clone();
    engine.register_op(OpDecl::sync("wasi_create", move |args| {
        let mut preopens = Vec::new();
        if let Some(Value::Array(pairs)) = args.first() {
            for pair in pairs {
                if let Value::Array(pair) = pair
                    && let (Some(guest), Some(host)) = (
                        pair.first().and_then(Value::as_str),
                        pair.get(1).and_then(Value::as_str),
                    )
                {
                    preopens.push((guest.to_string(), host.to_string()));
                }
            }
        }
        let mut table = t.borrow_mut();
        let id = table.next;
        table.next += 1;
        table.ctxs.insert(id, Ctx::new(preopens));
        Ok(Value::Number(f64::from(id)))
    }))?;

    let t = table.clone();
    engine.register_op(OpDecl::sync("wasi_fd_prestat_get", move |args| {
        Ok(answer_with(with_ctx(&t, &args, |ctx| {
            match ctx.fds.get(&u32_arg(&args, 1)) {
                Some(Entry::Preopen { guest, .. }) => Ok(Value::Bytes(encode_prestat(guest.len()))),
                _ => Err(errno::BADF),
            }
        })))
    }))?;

    let t = table.clone();
    engine.register_op(OpDecl::sync("wasi_fd_prestat_dir_name", move |args| {
        Ok(answer_with(with_ctx(&t, &args, |ctx| {
            match ctx.fds.get(&u32_arg(&args, 1)) {
                Some(Entry::Preopen { guest, .. }) => Ok(Value::Bytes(guest.as_bytes().to_vec())),
                _ => Err(errno::BADF),
            }
        })))
    }))?;

    // Describing a descriptor the guest holds reads nothing (D251), and a
    // libc asks it of stdio before anything else.
    let t = table.clone();
    engine.register_op(OpDecl::sync("wasi_fd_fdstat_get", move |args| {
        let fd = u32_arg(&args, 1);
        let stdio = match fd {
            0 => Some(rights::FD_READ),
            1 | 2 => Some(rights::FD_WRITE),
            _ => None,
        };
        if let Some(base) = stdio {
            let bytes = encode_fdstat(filetype::CHARACTER_DEVICE, base, 0);
            return Ok(answer_with(Ok(Value::Bytes(bytes))));
        }
        Ok(answer_with(with_ctx(&t, &args, |ctx| {
            match ctx.fds.get(&fd) {
                Some(Entry::Preopen { .. } | Entry::Dir { .. }) => Ok(Value::Bytes(encode_fdstat(
                    filetype::DIRECTORY,
                    rights::ALL,
                    rights::ALL,
                ))),
                Some(Entry::File { rights, .. }) => Ok(Value::Bytes(encode_fdstat(
                    filetype::REGULAR_FILE,
                    *rights,
                    0,
                ))),
                None => Err(errno::BADF),
            }
        })))
    }))?;

    let t = table.clone();
    engine.register_op(OpDecl::sync("wasi_fd_close", move |args| {
        let fd = u32_arg(&args, 1);
        if fd <= 2 {
            return Ok(answer(errno::SUCCESS));
        }
        let closed = with(&t, &args, |ctx, fs, files| {
            let held = match ctx.fds.remove(&fd).ok_or(errno::BADF)? {
                Entry::File { fd, .. } => {
                    files.release(u64::from(fd));
                    Some(fd)
                }
                Entry::Dir { dir } => Some(dir),
                Entry::Preopen { dir, .. } => dir,
            };
            match held {
                Some(fd) => fs.close(fd).map_err(|e| errno_of(&e)),
                None => Ok(()),
            }
        });
        Ok(answer(closed.err().unwrap_or(errno::SUCCESS)))
    }))?;

    // Positioning moves a descriptor the guest holds; it reads nothing, so it
    // needs the descriptor's right, not a host grant (D251). A seek of zero
    // from the current position is a tell, and `fd_tell` suffices for it.
    let t = table.clone();
    engine.register_op(OpDecl::sync("wasi_fd_seek", move |args| {
        let fd = u32_arg(&args, 1);
        if fd <= 2 {
            return Ok(answer_with(Err(errno::SPIPE)));
        }
        let offset = i64_arg(&args, 2);
        let whence = match u32_arg(&args, 3) {
            0 => SyncWhence::Start,
            1 => SyncWhence::Current,
            2 => SyncWhence::End,
            _ => return Ok(answer_with(Err(errno::INVAL))),
        };
        let tell_only = whence == SyncWhence::Current && offset == 0;
        Ok(answer_with(with(&t, &args, |ctx, fs, _| {
            let (file, held) = ctx.file(fd)?;
            let allowed = held & rights::FD_SEEK != 0 || (tell_only && held & rights::FD_TELL != 0);
            if !allowed {
                return Err(errno::NOTCAPABLE);
            }
            let pos = fs.seek(file, offset, whence).map_err(|e| errno_of(&e))?;
            Ok(Value::BigInt(i128::from(pos)))
        })))
    }))?;

    let t = table.clone();
    engine.register_op(OpDecl::sync("wasi_fd_tell", move |args| {
        let fd = u32_arg(&args, 1);
        if fd <= 2 {
            return Ok(answer_with(Err(errno::SPIPE)));
        }
        Ok(answer_with(with(&t, &args, |ctx, fs, _| {
            let (file, held) = ctx.file(fd)?;
            if held & rights::FD_TELL == 0 {
                return Err(errno::NOTCAPABLE);
            }
            let pos = fs
                .seek(file, 0, SyncWhence::Current)
                .map_err(|e| errno_of(&e))?;
            Ok(Value::BigInt(i128::from(pos)))
        })))
    }))?;

    let t = table.clone();
    engine.register_op(
        OpDecl::sync("wasi_fd_read", move |args| {
            let len = (u32_arg(&args, 2) as usize).min(MAX_READ);
            Ok(answer_with(with(&t, &args, |ctx, fs, _| {
                let (file, held) = ctx.file(u32_arg(&args, 1))?;
                if held & rights::FD_READ == 0 {
                    return Err(errno::NOTCAPABLE);
                }
                let mut buf = vec![0u8; len];
                let n = fs.read(file, &mut buf).map_err(|e| errno_of(&e))?;
                buf.truncate(n);
                Ok(Value::Bytes(buf))
            })))
        })
        .requires(Capability::FileRead),
    )?;

    let t = table.clone();
    engine.register_op(
        OpDecl::sync("wasi_fd_write", move |args| {
            Ok(answer_with(with(&t, &args, |ctx, fs, _| {
                let (file, held) = ctx.file(u32_arg(&args, 1))?;
                if held & rights::FD_WRITE == 0 {
                    return Err(errno::NOTCAPABLE);
                }
                let data = args.get(2).and_then(Value::as_bytes).unwrap_or_default();
                let n = fs.write(file, data).map_err(|e| errno_of(&e))?;
                Ok(Value::Number(n as f64))
            })))
        })
        .requires(Capability::FileWrite),
    )?;

    let t = table.clone();
    engine.register_op(
        OpDecl::sync("wasi_fd_filestat_get", move |args| {
            Ok(answer_with(with(&t, &args, |ctx, fs, _| {
                let fd = u32_arg(&args, 1);
                let held = match ctx.fds.get(&fd) {
                    Some(Entry::File { fd, .. }) => *fd,
                    Some(_) => ctx.dir(fs, fd)?,
                    None => return Err(errno::BADF),
                };
                let stat = fs.fstat(held).map_err(|e| errno_of(&e))?;
                Ok(Value::Bytes(encode_filestat(&stat)))
            })))
        })
        .requires(Capability::FileRead),
    )?;

    let t = table.clone();
    engine.register_op(
        OpDecl::sync("wasi_fd_readdir", move |args| {
            let room = u32_arg(&args, 2) as usize;
            let cookie = u64_arg(&args, 3);
            Ok(answer_with(with(&t, &args, |ctx, fs, _| {
                let dir = ctx.dir(fs, u32_arg(&args, 1))?;
                let entries = fs.read_dir_at(dir, ".").map_err(|e| errno_of(&e))?;
                Ok(Value::Bytes(encode_dirents(&entries, cookie, room)))
            })))
        })
        .requires(Capability::FileRead),
    )?;

    let t = table.clone();
    engine.register_op(
        OpDecl::sync("wasi_path_filestat_get", move |args| {
            let follow = u32_arg(&args, 2) & LOOKUP_SYMLINK_FOLLOW != 0;
            Ok(answer_with(with(&t, &args, |ctx, fs, _| {
                let dir = ctx.dir(fs, u32_arg(&args, 1))?;
                let path = path_arg(&args, 3)?;
                let stat = fs.stat_at(dir, &path, follow).map_err(|e| errno_of(&e))?;
                Ok(Value::Bytes(encode_filestat(&stat)))
            })))
        })
        .requires(Capability::FileRead),
    )?;

    let t = table.clone();
    engine.register_op(
        OpDecl::sync("wasi_path_readlink", move |args| {
            let room = u32_arg(&args, 3) as usize;
            Ok(answer_with(with(&t, &args, |ctx, fs, _| {
                let dir = ctx.dir(fs, u32_arg(&args, 1))?;
                let path = path_arg(&args, 2)?;
                let target = fs.read_link_at(dir, &path).map_err(|e| errno_of(&e))?;
                // Truncated to the guest's buffer, as `readlink(2)` does; the
                // guest sees a full buffer and asks again with a larger one.
                let bytes = target.as_bytes();
                Ok(Value::Bytes(bytes[..bytes.len().min(room)].to_vec()))
            })))
        })
        .requires(Capability::FileRead),
    )?;

    for (name, writes, capability) in [
        ("wasi_path_open_read", false, Capability::FileRead),
        ("wasi_path_open_write", true, Capability::FileWrite),
    ] {
        let t = table.clone();
        engine.register_op(
            OpDecl::sync(name, move |args| {
                Ok(answer_with(with(&t, &args, |ctx, fs, files| {
                    path_open(ctx, fs, files, &args, writes)
                })))
            })
            .requires(capability),
        )?;
    }

    for name in [
        "wasi_path_create_directory",
        "wasi_path_unlink_file",
        "wasi_path_remove_directory",
    ] {
        let t = table.clone();
        engine.register_op(
            OpDecl::sync(name, move |args| {
                let done = with(&t, &args, |ctx, fs, _| {
                    let dir = ctx.dir(fs, u32_arg(&args, 1))?;
                    let path = path_arg(&args, 2)?;
                    match name {
                        "wasi_path_create_directory" => fs.mkdir_at(dir, &path),
                        "wasi_path_unlink_file" => fs.remove_file_at(dir, &path),
                        _ => fs.remove_dir_at(dir, &path),
                    }
                    .map_err(|e| errno_of(&e))
                });
                Ok(answer(done.err().unwrap_or(errno::SUCCESS)))
            })
            .requires(Capability::FileWrite),
        )?;
    }

    let t = table;
    engine.register_op(
        OpDecl::sync("wasi_path_rename", move |args| {
            let done = with(&t, &args, |ctx, fs, _| {
                let from_dir = ctx.dir(fs, u32_arg(&args, 1))?;
                let from = path_arg(&args, 2)?;
                let to_dir = ctx.dir(fs, u32_arg(&args, 3))?;
                let to = path_arg(&args, 4)?;
                fs.rename_at(from_dir, &from, to_dir, &to)
                    .map_err(|e| errno_of(&e))
            });
            Ok(answer(done.err().unwrap_or(errno::SUCCESS)))
        })
        .requires(Capability::FileWrite),
    )?;

    Ok(())
}

/// `path_open(ctx, dirfd, dirflags, path, oflags, rights_base,
/// rights_inheriting, fdflags)`, from the op's arguments.
fn path_open(
    ctx: &mut Ctx,
    fs: &dyn SyncFileSystem,
    files: &Handles,
    args: &[Value],
    gate_writes: bool,
) -> std::result::Result<Value, u16> {
    let oflags = u32_arg(args, 4);
    let held = u64_arg(args, 5) & rights::ALL;
    let fdflags = u32_arg(args, 7);
    let writes = open_writes(oflags, held);
    if writes != gate_writes {
        // The wrong gate for this open: the read one never writes, and the
        // write one is not a way to read with a write grant alone. Refused
        // before the provider is asked anything.
        return Err(errno::NOTCAPABLE);
    }
    let dir = ctx.dir(fs, u32_arg(args, 1))?;
    let path = path_arg(args, 3)?;
    let follow = u32_arg(args, 2) & LOOKUP_SYMLINK_FOLLOW != 0;
    // Without `SYMLINK_FOLLOW` a link at the final component is not opened
    // (POSIX `O_NOFOLLOW`). Followed or not, the provider keeps every
    // resolution beneath the directory: this decides only *whether* to
    // follow a link that stays inside.
    if !follow
        && let Ok(stat) = fs.stat_at(dir, &path, false)
        && stat.is_symlink
    {
        return Err(errno::LOOP);
    }
    let directory = oflags & OFLAGS_DIRECTORY != 0;
    let options = SyncOpenOptions {
        // The host file is opened for what the rights ask (D251): a
        // write-only descriptor is not readable underneath. One asking for
        // neither still needs a handle, so it is a read-only one.
        read: held & rights::FD_READ != 0 || !writes,
        write: writes,
        create: oflags & OFLAGS_CREAT != 0,
        create_new: oflags & OFLAGS_EXCL != 0,
        truncate: oflags & OFLAGS_TRUNC != 0,
        append: fdflags & FDFLAGS_APPEND != 0,
        directory,
    };
    let opened = fs.open_at(dir, &path, options).map_err(|e| errno_of(&e))?;
    let entry = if directory {
        Entry::Dir { dir: opened }
    } else {
        files.own(u64::from(opened));
        Entry::File {
            fd: opened,
            rights: held,
        }
    };
    Ok(Value::Number(f64::from(ctx.insert(entry))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u64_at(bytes: &[u8], at: usize) -> u64 {
        u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
    }

    fn u32_at(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    /// Review F21: `size` was written at 24 (`nlink`) and the times one field
    /// early, so a 9-byte file reported its mtime in nanoseconds as its size.
    #[test]
    fn filestat_fields_are_at_the_preview1_offsets() {
        let stat = FileStat {
            size: 9,
            is_file: true,
            is_dir: false,
            is_symlink: false,
            mtime_ms: Some(1_796_465_721_875.5),
        };
        let bytes = encode_filestat(&stat);
        assert_eq!(bytes.len(), 64);
        assert_eq!(u64_at(&bytes, 0), 0, "dev");
        assert_eq!(u64_at(&bytes, 8), 0, "ino");
        assert_eq!(bytes[16], filetype::REGULAR_FILE, "filetype");
        assert!(bytes[17..24].iter().all(|b| *b == 0), "padding");
        assert_eq!(u64_at(&bytes, 24), 0, "nlink");
        assert_eq!(u64_at(&bytes, 32), 9, "size");
        let ns = 1_796_465_721_875_500_000;
        for (at, field) in [(40, "atim"), (48, "mtim"), (56, "ctim")] {
            assert_eq!(u64_at(&bytes, at), ns, "{field}");
        }
    }

    #[test]
    fn a_link_is_reported_as_one() {
        let link = FileStat {
            size: 0,
            is_file: false,
            is_dir: false,
            is_symlink: true,
            mtime_ms: None,
        };
        assert_eq!(encode_filestat(&link)[16], filetype::SYMBOLIC_LINK);
        assert_eq!(filetype_of(false, true, false), filetype::DIRECTORY);
        assert_eq!(filetype_of(false, false, false), filetype::UNKNOWN);
    }

    #[test]
    fn fdstat_and_prestat_fields_are_at_the_preview1_offsets() {
        let bytes = encode_fdstat(filetype::DIRECTORY, 0x1234, 0x5678);
        assert_eq!(bytes.len(), 24);
        assert_eq!(bytes[0], filetype::DIRECTORY, "fs_filetype");
        assert_eq!(&bytes[1..8], &[0; 7], "fs_flags and padding");
        assert_eq!(u64_at(&bytes, 8), 0x1234, "fs_rights_base");
        assert_eq!(u64_at(&bytes, 16), 0x5678, "fs_rights_inheriting");

        let bytes = encode_prestat("/sandbox".len());
        assert_eq!(bytes.len(), 8);
        assert_eq!(bytes[0], 0, "tag: a directory");
        assert_eq!(u32_at(&bytes, 4), 8, "pr_name_len");
    }

    #[test]
    fn dirents_pack_resume_from_a_cookie_and_cut_at_the_buffer() {
        let entry = |name: &str, is_dir: bool, is_symlink: bool| DirEntry {
            name: name.to_string(),
            is_file: !is_dir && !is_symlink,
            is_dir,
            is_symlink,
        };
        let entries = [
            entry("a.txt", false, false),
            entry("sub", true, false),
            entry("link", false, true),
        ];
        let bytes = encode_dirents(&entries, 0, 4096);
        let mut at = 0;
        let mut seen = Vec::new();
        while at < bytes.len() {
            let next = u64_at(&bytes, at);
            let len = u32_at(&bytes, at + 16) as usize;
            let kind = bytes[at + 20];
            let name = std::str::from_utf8(&bytes[at + 24..at + 24 + len]).unwrap();
            seen.push((next, name.to_string(), kind));
            at += 24 + len;
        }
        assert_eq!(
            seen,
            [
                (1, "a.txt".into(), filetype::REGULAR_FILE),
                (2, "sub".into(), filetype::DIRECTORY),
                (3, "link".into(), filetype::SYMBOLIC_LINK),
            ]
        );
        // From cookie 2, only the last record; a buffer smaller than a record
        // is filled exactly, which the guest reads as "more to come".
        let resumed = encode_dirents(&entries, 2, 4096);
        assert_eq!(resumed.len(), 24 + 4);
        assert_eq!(u64_at(&resumed, 0), 3);
        assert_eq!(encode_dirents(&entries, 0, 10).len(), 10);
        assert!(encode_dirents(&entries, 3, 4096).is_empty());
        assert!(encode_dirents(&entries, u64::MAX, 4096).is_empty());
    }

    #[test]
    fn errors_map_to_errnos_by_code() {
        let coded = |code| ProviderError::Coded {
            code,
            message: "not consulted".into(),
        };
        for (code, expected) in [
            (ErrorCode::JailEscape, errno::NOTCAPABLE),
            (ErrorCode::PermissionDenied, errno::NOTCAPABLE),
            (ErrorCode::NotFound, errno::NOENT),
            (ErrorCode::AlreadyExists, errno::EXIST),
            (ErrorCode::NotDirectory, errno::NOTDIR),
            (ErrorCode::IsDirectory, errno::ISDIR),
            (ErrorCode::DirectoryNotEmpty, errno::NOTEMPTY),
            (ErrorCode::InvalidPath, errno::INVAL),
            // The kernel's EINVAL (a seek past what the filesystem holds), not EIO.
            (ErrorCode::InvalidArgument, errno::INVAL),
            (ErrorCode::Io, errno::IO),
        ] {
            assert_eq!(errno_of(&coded(code)), expected, "{code:?}");
        }
        // A message that merely says "not found" is not a code.
        assert_eq!(
            errno_of(&ProviderError::Other("not found".into())),
            errno::IO
        );
    }

    #[test]
    fn guest_paths_are_utf8_without_nul_or_backslash() {
        let arg = |b: &[u8]| path_arg(&[Value::Bytes(b.to_vec())], 0);
        assert_eq!(arg(b"a/b.txt"), Ok("a/b.txt".to_string()));
        assert_eq!(arg(b"../x"), Ok("../x".to_string()), "the jail judges ..");
        assert_eq!(arg(b"a\\b"), Err(errno::NOTCAPABLE));
        assert_eq!(arg(b"a\0b"), Err(errno::NOTCAPABLE));
        assert_eq!(arg(b"\xff"), Err(errno::ILSEQ));
        assert_eq!(arg(b""), Err(errno::NOENT));
    }

    #[test]
    fn an_open_writes_when_its_rights_or_flags_do() {
        assert!(!open_writes(0, rights::FD_READ));
        assert!(
            !open_writes(OFLAGS_DIRECTORY, rights::ALL),
            "a directory is read"
        );
        assert!(open_writes(0, rights::FD_WRITE));
        assert!(open_writes(0, rights::FD_ALLOCATE));
        assert!(open_writes(OFLAGS_CREAT, 0));
        assert!(open_writes(OFLAGS_TRUNC, rights::FD_READ));
    }
}
