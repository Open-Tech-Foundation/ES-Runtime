//! Synchronous host ops backing `runtime:wasi`'s file calls, routed through the
//! [`SyncFileSystem`] provider.
//!
//! These are the only **sync** I/O ops in the runtime, and they exist for one
//! reason: WASI's syscalls are synchronous, so a guest calling `fd_read` has no
//! way to await (see the [`SyncFileSystem`] docs). They block the runtime's
//! thread for the duration of the call.
//!
//! The gating is identical to `runtime:fs`: reads need `Capability::FileRead`,
//! mutations need `Capability::FileWrite`, and the provider confines every path
//! to its root jail. A WASI guest therefore passes exactly the same two checks —
//! the capability, then the jail — as any other file access. With no provider
//! installed, every op fails cleanly and `runtime:wasi` reports `ENOTCAPABLE`.
//!
//! The descriptor ops carry a third check: the fd must be **this agent's**
//! (D50, [`crate::handles`]). The provider is shared across agents and hands
//! out small sequential numbers, so an fd is not evidence of anything on its
//! own — and a handle opened under a wider path scope must not become readable
//! from an agent with a narrower one just because it can count.

use std::sync::Arc;

use es_runtime_common::{Capability, ExceptionClass, IntoException};
use es_runtime_engine::{Engine, OpDecl, OpError, Value};
use es_runtime_providers::{
    DirEntry, FileStat, ProviderError, SyncFileSystem, SyncOpenOptions, SyncWhence,
};

use crate::Result;
use crate::handles::Handles;

/// The most one `sync_fs_read` reads: a guest-chosen length is never a host
/// allocation larger than this.
const MAX_READ: usize = 16 * 1024 * 1024;

/// Registers the synchronous filesystem ops, capturing the (optional) provider.
pub(crate) fn install(
    engine: &mut dyn Engine,
    fs: Option<Arc<dyn SyncFileSystem>>,
    inventory: &crate::handles::Inventory,
) -> Result<()> {
    // The descriptors this agent opened.
    let fds = inventory.track(Handles::new("file descriptor"));

    // Opening is split in two so each half carries the right gate — `requires`
    // takes a single capability, and a read-only open must not demand
    // `FileWrite`. Which one the guest calls is decided by the requested mode.
    //
    // Enforcement stays per-operation regardless of how the handle was obtained:
    // reading bytes goes through the `FileRead`-gated `sync_fs_read` and writing
    // through the `FileWrite`-gated `sync_fs_write`, so a handle opened under one
    // capability cannot be used to do the other's work.
    let f = fs.clone();
    let owned = fds.clone();
    engine.register_op(
        OpDecl::sync("sync_fs_open", move |args| {
            let fs = require(&f)?;
            let options = open_options(&args, 1);
            if options.write || options.create || options.create_new || options.truncate {
                return Err(OpError::type_error(
                    "a mutating open must go through sync_fs_open_write",
                ));
            }
            let fd = fs.open(&arg_str(&args, 0), options).map_err(map_err)?;
            Ok(Value::Number(owned.own(u64::from(fd)) as f64))
        })
        .requires(Capability::FileRead),
    )?;

    let f = fs.clone();
    let owned = fds.clone();
    engine.register_op(
        OpDecl::sync("sync_fs_open_write", move |args| {
            let fs = require(&f)?;
            let fd = fs
                .open(&arg_str(&args, 0), open_options(&args, 1))
                .map_err(map_err)?;
            Ok(Value::Number(owned.own(u64::from(fd)) as f64))
        })
        .requires(Capability::FileWrite),
    )?;

    let f = fs.clone();
    let owned = fds.clone();
    engine.register_op(
        OpDecl::sync("sync_fs_read", move |args| {
            let fs = require(&f)?;
            let fd = owned_fd(&owned, &args)?;
            // The length is the guest's, up to 4 GiB, and the buffer is the
            // host's — outside every V8 heap limit. A read may return less
            // than asked (POSIX `read`, WASI `fd_read`), so one is capped and
            // the caller asks again.
            let len = (arg_u32(&args, 1) as usize).min(MAX_READ);
            let mut buf = vec![0u8; len];
            let n = fs.read(fd, &mut buf).map_err(map_err)?;
            buf.truncate(n);
            Ok(Value::Bytes(buf))
        })
        .requires(Capability::FileRead),
    )?;

    let f = fs.clone();
    let owned = fds.clone();
    engine.register_op(
        OpDecl::sync("sync_fs_write", move |args| {
            let fs = require(&f)?;
            let fd = owned_fd(&owned, &args)?;
            let data = match args.get(1) {
                Some(Value::Bytes(b)) => b.clone(),
                _ => return Err(OpError::type_error("sync_fs_write expects bytes")),
            };
            let n = fs.write(fd, &data).map_err(map_err)?;
            Ok(Value::Number(n as f64))
        })
        .requires(Capability::FileWrite),
    )?;

    // Seeking moves a descriptor the guest already holds and reports where it
    // is: it reads nothing and touches no path, so like `close` it carries no
    // capability, only the ownership check (D251). It was gated on `FileRead`,
    // so a write-only descriptor could be written but not positioned —
    // WASI's `fd_seek` and `fd_tell` failed on every file opened for writing.
    //
    // The offset and the position are 64-bit (WASI's `filedelta` and
    // `filesize`), so both cross as BigInt: a JS number is exact only to
    // 2^53, and a seek past that landed somewhere else.
    let f = fs.clone();
    let owned = fds.clone();
    engine.register_op(OpDecl::sync("sync_fs_seek", move |args| {
        let fs = require(&f)?;
        let fd = owned_fd(&owned, &args)?;
        let offset = match args.get(1) {
            Some(Value::BigInt(n)) => i64::try_from(*n)
                .map_err(|_| OpError::range_error("sync_fs_seek offset is outside 64 bits"))?,
            _ => return Err(OpError::type_error("sync_fs_seek expects a BigInt offset")),
        };
        let whence = match args.get(2).and_then(Value::as_number) {
            Some(0.0) => SyncWhence::Start,
            Some(1.0) => SyncWhence::Current,
            Some(2.0) => SyncWhence::End,
            // Not "from the start", as an unknown whence used to mean.
            _ => return Err(OpError::type_error("sync_fs_seek whence is 0, 1 or 2")),
        };
        let pos = fs.seek(fd, offset, whence).map_err(map_err)?;
        Ok(Value::BigInt(i128::from(pos)))
    }))?;

    // Closing releases a handle the guest already holds; it grants nothing and
    // touches no path, so it carries no capability of its own — only the
    // ownership check, without which an agent could close descriptors belonging
    // to another and have its reads start landing on a reissued fd.
    let f = fs.clone();
    let owned = fds.clone();
    engine.register_op(OpDecl::sync("sync_fs_close", move |args| {
        let fs = require(&f)?;
        let fd = arg_u32(&args, 0);
        owned.check_and_release(u64::from(fd))?;
        fs.close(fd).map_err(map_err)?;
        Ok(Value::Undefined)
    }))?;

    let f = fs.clone();
    let owned = fds;
    engine.register_op(
        OpDecl::sync("sync_fs_fstat", move |args| {
            let fs = require(&f)?;
            let stat = fs.fstat(owned_fd(&owned, &args)?).map_err(map_err)?;
            Ok(stat_value(&stat))
        })
        .requires(Capability::FileRead),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::sync("sync_fs_stat", move |args| {
            let fs = require(&f)?;
            let stat = fs.stat(&arg_str(&args, 0)).map_err(map_err)?;
            Ok(stat_value(&stat))
        })
        .requires(Capability::FileRead),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::sync("sync_fs_readdir", move |args| {
            let fs = require(&f)?;
            let entries = fs.read_dir(&arg_str(&args, 0)).map_err(map_err)?;
            Ok(Value::Array(entries.iter().map(entry_value).collect()))
        })
        .requires(Capability::FileRead),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::sync("sync_fs_mkdir", move |args| {
            let fs = require(&f)?;
            fs.mkdir(&arg_str(&args, 0)).map_err(map_err)?;
            Ok(Value::Undefined)
        })
        .requires(Capability::FileWrite),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::sync("sync_fs_remove_file", move |args| {
            let fs = require(&f)?;
            fs.remove_file(&arg_str(&args, 0)).map_err(map_err)?;
            Ok(Value::Undefined)
        })
        .requires(Capability::FileWrite),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::sync("sync_fs_remove_dir", move |args| {
            let fs = require(&f)?;
            fs.remove_dir(&arg_str(&args, 0)).map_err(map_err)?;
            Ok(Value::Undefined)
        })
        .requires(Capability::FileWrite),
    )?;

    engine.register_op(
        OpDecl::sync("sync_fs_rename", move |args| {
            let fs = require(&fs)?;
            fs.rename(&arg_str(&args, 0), &arg_str(&args, 1))
                .map_err(map_err)?;
            Ok(Value::Undefined)
        })
        .requires(Capability::FileWrite),
    )?;

    Ok(())
}

/// The descriptor at argument 0, if this agent opened it.
fn owned_fd(owned: &Handles, args: &[Value]) -> std::result::Result<u32, OpError> {
    let fd = arg_u32(args, 0);
    owned.check(u64::from(fd))?;
    Ok(fd)
}

fn require(
    fs: &Option<Arc<dyn SyncFileSystem>>,
) -> std::result::Result<Arc<dyn SyncFileSystem>, OpError> {
    fs.clone().ok_or_else(|| {
        OpError::new(
            ExceptionClass::Error,
            "no synchronous filesystem is available in this runtime",
        )
    })
}

fn map_err(e: ProviderError) -> OpError {
    OpError::new(e.exception_class(), e.exception_message()).with_code_opt(e.code())
}

fn arg_str(args: &[Value], i: usize) -> String {
    args.get(i)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn arg_u32(args: &[Value], i: usize) -> u32 {
    let n = args.get(i).and_then(Value::as_number).unwrap_or(0.0);
    if n.is_finite() && n >= 0.0 {
        n as u32
    } else {
        0
    }
}

fn arg_bool(args: &[Value], i: usize, key: &str) -> bool {
    match args.get(i) {
        Some(Value::Object(pairs)) => pairs
            .iter()
            .find(|(k, _)| k == key)
            .is_some_and(|(_, v)| matches!(v, Value::Bool(true))),
        _ => false,
    }
}

fn open_options(args: &[Value], i: usize) -> SyncOpenOptions {
    SyncOpenOptions {
        read: arg_bool(args, i, "read"),
        write: arg_bool(args, i, "write"),
        create: arg_bool(args, i, "create"),
        create_new: arg_bool(args, i, "createNew"),
        truncate: arg_bool(args, i, "truncate"),
        append: arg_bool(args, i, "append"),
        directory: arg_bool(args, i, "directory"),
    }
}

fn stat_value(s: &FileStat) -> Value {
    Value::Object(vec![
        ("size".into(), Value::Number(s.size as f64)),
        ("isFile".into(), Value::Bool(s.is_file)),
        ("isDir".into(), Value::Bool(s.is_dir)),
        ("isSymlink".into(), Value::Bool(s.is_symlink)),
        (
            "mtimeMs".into(),
            s.mtime_ms.map_or(Value::Null, Value::Number),
        ),
    ])
}

fn entry_value(e: &DirEntry) -> Value {
    Value::Object(vec![
        ("name".into(), Value::String(e.name.clone())),
        ("isFile".into(), Value::Bool(e.is_file)),
        ("isDir".into(), Value::Bool(e.is_dir)),
        ("isSymlink".into(), Value::Bool(e.is_symlink)),
    ])
}
