//! Host ops backing `runtime:fs` (SPEC §11, DECISIONS D25), routed through the
//! [`FileSystem`] provider. Reads are gated on `Capability::FileRead` and
//! mutations on `Capability::FileWrite` — the security boundary is the op (D7) —
//! and the provider confines every path to its root jail. All ops are async
//! because file I/O is blocking work the driver offloads. `stat`/`readDir`
//! return JSON strings the prelude `JSON.parse`s (like `fetch`).

use std::sync::Arc;

use es_runtime_common::{Capability, ErrorCode, ExceptionClass, IntoException};
use es_runtime_engine::{Engine, OpDecl, OpError, Value};
use es_runtime_providers::{
    DirEntry, FileStat, FileSystem, GlobScanOptions, ProviderError, SymlinkKind,
};

use crate::Result;

/// Registers the `runtime:fs` ops, capturing the (optional) [`FileSystem`].
pub(crate) fn install(engine: &mut dyn Engine, fs: Option<Arc<dyn FileSystem>>) -> Result<()> {
    let f = fs.clone();
    engine.register_op(
        OpDecl::typed_async("fs_read", move |path: String| {
            let f = f.clone();
            async move { require(&f)?.read(path).await.map_err(map_err) }
        })
        .requires(Capability::FileRead),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::typed_async("fs_stat", move |path: String| {
            let f = f.clone();
            async move {
                let s = require(&f)?.stat(path).await.map_err(map_err)?;
                Ok(stat_value(&s))
            }
        })
        .requires(Capability::FileRead),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::typed_async("fs_exists", move |path: String| {
            let f = f.clone();
            async move { require(&f)?.exists(path).await.map_err(map_err) }
        })
        .requires(Capability::FileRead),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::typed_async("fs_read_dir", move |path: String| {
            let f = f.clone();
            async move {
                let entries = require(&f)?.read_dir(path).await.map_err(map_err)?;
                Ok(dir_value(&entries))
            }
        })
        .requires(Capability::FileRead),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::typed_async(
            "fs_write",
            move |path: String, data: Value, append: bool| {
                let f = f.clone();
                // A `Value`, not `Vec<u8>`: the payload is bytes or a string. A
                // Uint8Array arrives as `Value::Bytes` (the one copy) and its Vec is
                // taken; a string arrives as `Value::String` and its already-UTF-8
                // bytes are taken — so writing a string costs no JS-side
                // `TextEncoder` buffer and no second copy here.
                let data = data.into_bytes();
                async move {
                    let Some(data) = data else {
                        return Err(OpError::type_error(
                            "fs_write: argument 2 must be a string or a typed array",
                        ));
                    };
                    let n = require(&f)?
                        .write(path, data, append)
                        .await
                        .map_err(map_err)?;
                    Ok(n as f64)
                }
            },
        )
        .requires(Capability::FileWrite),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::typed_async("fs_mkdir", move |path: String, recursive: bool| {
            let f = f.clone();
            async move { require(&f)?.mkdir(path, recursive).await.map_err(map_err) }
        })
        .requires(Capability::FileWrite),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::typed_async("fs_remove", move |path: String, recursive: bool| {
            let f = f.clone();
            async move { require(&f)?.remove(path, recursive).await.map_err(map_err) }
        })
        .requires(Capability::FileWrite),
    )?;

    // `file().type`: a name's extension, looked up — no capability and no
    // provider, because nothing is read. The one table esdev serves with too.
    engine.register_op(OpDecl::sync("fs_content_type", move |args| {
        let path = arg_str(&args, 0);
        Ok(Value::String(
            es_runtime_common::mime::content_type(&path)
                .unwrap_or_default()
                .to_string(),
        ))
    }))?;

    // glob match is pure pattern matching — no capability (still needs a
    // provider, which holds the matcher implementation).
    let f = fs.clone();
    engine.register_op(OpDecl::sync("glob_match", move |args| {
        let pattern = arg_str(&args, 0);
        let path = arg_str(&args, 1);
        Ok(Value::Bool(
            require(&f)?.glob_match(&pattern, &path).map_err(map_err)?,
        ))
    }))?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::r#async("glob_scan", move |args| {
            let f = f.clone();
            let base = arg_str(&args, 0);
            let pattern = arg_str(&args, 1);
            let opts = GlobScanOptions {
                dot: arg_bool(&args, 2),
                absolute: arg_bool(&args, 3),
                only_files: arg_bool(&args, 4),
                follow_symlinks: arg_bool(&args, 5),
            };
            Box::pin(async move {
                let paths = require(&f)?
                    .glob_scan(base, pattern, opts)
                    .await
                    .map_err(map_err)?;
                Ok(strings_value(&paths))
            })
        })
        .requires(Capability::FileRead),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::r#async("fs_rename", move |args| {
            let f = f.clone();
            let from = arg_str(&args, 0);
            let to = arg_str(&args, 1);
            Box::pin(async move {
                require(&f)?.rename(from, to).await.map_err(map_err)?;
                Ok(Value::Undefined)
            })
        })
        .requires(Capability::FileWrite),
    )?;

    // A copy reads one path and writes another, so it names both grants. Gating
    // it on the write alone would let a guest with no read access duplicate a
    // file it cannot see into somewhere it can reach by another route.
    let f = fs.clone();
    engine.register_op(
        OpDecl::r#async("fs_copy", move |args| {
            let f = f.clone();
            let from = arg_str(&args, 0);
            let to = arg_str(&args, 1);
            Box::pin(async move {
                let n = require(&f)?.copy(from, to).await.map_err(map_err)?;
                Ok(Value::Number(n as f64))
            })
        })
        .requires(Capability::FileRead)
        .requires(Capability::FileWrite),
    )?;

    // Where the program was started, relative to the entry's directory: the
    // base `runtime:workers` keeps durable state under (D129). Gated on read,
    // as the walk up it replaces was.
    let f = fs.clone();
    engine.register_op(
        OpDecl::r#async("fs_working_dir", move |_args| {
            let f = f.clone();
            Box::pin(async move {
                Ok(match require(&f)?.working_dir_from_base() {
                    Some(dir) => Value::String(dir),
                    None => Value::Null,
                })
            })
        })
        .requires(Capability::FileRead),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::r#async("fs_real_path", move |args| {
            let f = f.clone();
            let path = arg_str(&args, 0);
            Box::pin(async move {
                let real = require(&f)?.real_path(path).await.map_err(map_err)?;
                Ok(Value::String(real))
            })
        })
        .requires(Capability::FileRead),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::r#async("fs_read_link", move |args| {
            let f = f.clone();
            let path = arg_str(&args, 0);
            Box::pin(async move {
                let target = require(&f)?.read_link(path).await.map_err(map_err)?;
                Ok(Value::String(target))
            })
        })
        .requires(Capability::FileRead),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::r#async("fs_symlink", move |args| {
            let f = f.clone();
            let target = arg_str(&args, 0);
            let path = arg_str(&args, 1);
            // Windows makes a link to a directory a different object from a
            // link to a file and picks at creation; anything else is inferred
            // from the target by the provider. Unix has one kind.
            let kind = match args.get(2).and_then(Value::as_str) {
                Some("dir") => Some(SymlinkKind::Dir),
                Some("file") => Some(SymlinkKind::File),
                _ => None,
            };
            Box::pin(async move {
                require(&f)?
                    .symlink(target, path, kind)
                    .await
                    .map_err(map_err)?;
                Ok(Value::Undefined)
            })
        })
        // The write alone. Creating a link stores a string; it reads nothing —
        // and reading *through* it later is a read, gated where reads are.
        .requires(Capability::FileWrite),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::r#async("fs_truncate", move |args| {
            let f = f.clone();
            let path = arg_str(&args, 0);
            let len = args
                .get(1)
                .and_then(Value::as_number)
                .unwrap_or(0.0)
                .max(0.0) as u64;
            Box::pin(async move {
                require(&f)?.truncate(path, len).await.map_err(map_err)?;
                Ok(Value::Undefined)
            })
        })
        .requires(Capability::FileWrite),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::r#async("fs_chmod", move |args| {
            let f = f.clone();
            let path = arg_str(&args, 0);
            let mode = args
                .get(1)
                .and_then(Value::as_number)
                .unwrap_or(0.0)
                .max(0.0) as u32;
            Box::pin(async move {
                require(&f)?.chmod(path, mode).await.map_err(map_err)?;
                Ok(Value::Undefined)
            })
        })
        .requires(Capability::FileWrite),
    )?;

    let f = fs.clone();
    engine.register_op(
        OpDecl::r#async("fs_make_temp_dir", move |args| {
            let f = f.clone();
            let dir = arg_str(&args, 0);
            let prefix = arg_str(&args, 1);
            Box::pin(async move {
                let made = require(&f)?
                    .make_temp_dir(dir, prefix)
                    .await
                    .map_err(map_err)?;
                Ok(Value::String(made))
            })
        })
        .requires(Capability::FileWrite),
    )?;

    engine.register_op(
        OpDecl::r#async("fs_make_temp_file", move |args| {
            let f = fs.clone();
            let dir = arg_str(&args, 0);
            let prefix = arg_str(&args, 1);
            Box::pin(async move {
                let made = require(&f)?
                    .make_temp_file(dir, prefix)
                    .await
                    .map_err(map_err)?;
                Ok(Value::String(made))
            })
        })
        .requires(Capability::FileWrite),
    )?;

    Ok(())
}

fn arg_str(args: &[Value], i: usize) -> String {
    args.get(i)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn arg_bool(args: &[Value], i: usize) -> bool {
    matches!(args.get(i), Some(Value::Bool(true)))
}

fn require(fs: &Option<Arc<dyn FileSystem>>) -> std::result::Result<Arc<dyn FileSystem>, OpError> {
    fs.clone().ok_or_else(|| {
        OpError::new(
            ExceptionClass::Error,
            "filesystem is unavailable (no FileSystem provider configured)",
        )
        .with_code(ErrorCode::ProviderUnavailable)
    })
}

/// Args: [path]. Whether a write under `path` — relative to the working
/// directory — would be admitted, answered at once: for a setting such as
/// `configure({ dir })` that names where it will write later, so a directory
/// outside the jail or the write scope is refused where it was given (F19).
/// Creates nothing. Without a synchronous provider, admits everything and
/// leaves the answer to the write.
pub(crate) fn install_sync_checks(
    engine: &mut dyn Engine,
    sync_fs: Option<Arc<dyn es_runtime_providers::SyncFileSystem>>,
) -> Result<()> {
    engine.register_op(
        OpDecl::sync("fs_admits_write", move |args| {
            let path = args.first().and_then(Value::as_str).unwrap_or("");
            if let Some(fs) = &sync_fs {
                fs.admits_write(path).map_err(map_err)?;
            }
            Ok(Value::Undefined)
        })
        .requires(Capability::FileWrite),
    )?;
    Ok(())
}

fn map_err(e: ProviderError) -> OpError {
    OpError::new(e.exception_class(), e.exception_message()).with_code_opt(e.code())
}

fn stat_value(s: &FileStat) -> Value {
    Value::Object(vec![
        ("size".to_string(), Value::Number(s.size as f64)),
        ("isFile".to_string(), Value::Bool(s.is_file)),
        ("isDir".to_string(), Value::Bool(s.is_dir)),
        ("isSymlink".to_string(), Value::Bool(s.is_symlink)),
        (
            "mtimeMs".to_string(),
            s.mtime_ms.map(Value::Number).unwrap_or(Value::Null),
        ),
    ])
}

fn strings_value(items: &[String]) -> Value {
    Value::Array(items.iter().map(|s| Value::String(s.clone())).collect())
}

fn dir_value(entries: &[DirEntry]) -> Value {
    Value::Array(
        entries
            .iter()
            .map(|e| {
                Value::Object(vec![
                    ("name".to_string(), Value::String(e.name.clone())),
                    ("isFile".to_string(), Value::Bool(e.is_file)),
                    ("isDir".to_string(), Value::Bool(e.is_dir)),
                    ("isSymlink".to_string(), Value::Bool(e.is_symlink)),
                ])
            })
            .collect(),
    )
}
