//! Filesystem ops: capability gates and what each refuses.

use super::*;

/// A [`SyncFileSystem`] that records what it was asked to do and never
/// touches a real disk — enough to prove the *gate* is what stops a call,
/// rather than the filesystem happening to fail.
#[derive(Default)]
struct RecordingSyncFs {
    calls: Mutex<Vec<String>>,
}

impl es_runtime_providers::SyncFileSystem for RecordingSyncFs {
    fn open(
        &self,
        path: &str,
        _options: es_runtime_providers::SyncOpenOptions,
    ) -> std::result::Result<u32, es_runtime_providers::ProviderError> {
        self.calls.lock().unwrap().push(format!("open {path}"));
        Ok(1)
    }
    fn read(
        &self,
        _fd: u32,
        buf: &mut [u8],
    ) -> std::result::Result<usize, es_runtime_providers::ProviderError> {
        self.calls.lock().unwrap().push("read".into());
        let data = b"data";
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }
    fn write(
        &self,
        _fd: u32,
        data: &[u8],
    ) -> std::result::Result<usize, es_runtime_providers::ProviderError> {
        self.calls.lock().unwrap().push("write".into());
        Ok(data.len())
    }
    fn seek(
        &self,
        _fd: u32,
        _offset: i64,
        _whence: es_runtime_providers::SyncWhence,
    ) -> std::result::Result<u64, es_runtime_providers::ProviderError> {
        Ok(0)
    }
    fn close(&self, _fd: u32) -> std::result::Result<(), es_runtime_providers::ProviderError> {
        Ok(())
    }
    fn fstat(
        &self,
        _fd: u32,
    ) -> std::result::Result<es_runtime_providers::FileStat, es_runtime_providers::ProviderError>
    {
        Ok(es_runtime_providers::FileStat {
            size: 4,
            is_file: true,
            is_dir: false,
            is_symlink: false,
            mtime_ms: None,
        })
    }
    fn open_at(
        &self,
        _dir: u32,
        path: &str,
        _options: es_runtime_providers::SyncOpenOptions,
    ) -> std::result::Result<u32, es_runtime_providers::ProviderError> {
        self.calls.lock().unwrap().push(format!("open_at {path}"));
        Ok(2)
    }
    fn stat_at(
        &self,
        _dir: u32,
        _path: &str,
        _follow: bool,
    ) -> std::result::Result<es_runtime_providers::FileStat, es_runtime_providers::ProviderError>
    {
        Ok(es_runtime_providers::FileStat {
            size: 4,
            is_file: true,
            is_dir: false,
            is_symlink: false,
            mtime_ms: None,
        })
    }
    fn read_dir_at(
        &self,
        _dir: u32,
        _path: &str,
    ) -> std::result::Result<Vec<es_runtime_providers::DirEntry>, es_runtime_providers::ProviderError>
    {
        Ok(Vec::new())
    }
    fn read_link_at(
        &self,
        _dir: u32,
        _path: &str,
    ) -> std::result::Result<String, es_runtime_providers::ProviderError> {
        Ok(String::new())
    }
    fn mkdir_at(
        &self,
        _dir: u32,
        path: &str,
    ) -> std::result::Result<(), es_runtime_providers::ProviderError> {
        self.calls.lock().unwrap().push(format!("mkdir {path}"));
        Ok(())
    }
    fn remove_file_at(
        &self,
        _dir: u32,
        _path: &str,
    ) -> std::result::Result<(), es_runtime_providers::ProviderError> {
        Ok(())
    }
    fn remove_dir_at(
        &self,
        _dir: u32,
        _path: &str,
    ) -> std::result::Result<(), es_runtime_providers::ProviderError> {
        Ok(())
    }
    fn rename_at(
        &self,
        _from_dir: u32,
        _from: &str,
        _to_dir: u32,
        _to: &str,
    ) -> std::result::Result<(), es_runtime_providers::ProviderError> {
        Ok(())
    }
}

fn runtime_with_sync_fs(fs: Arc<RecordingSyncFs>) -> Runtime {
    let engine = V8Engine::new(Limits::default()).expect("engine");
    Runtime::new(Box::new(engine), test_providers().with_sync_file_system(fs)).expect("runtime")
}

fn runtime_with_memory_fs() -> Runtime {
    let engine = V8Engine::new(Limits::default()).expect("engine");
    Runtime::new(
        Box::new(engine),
        test_providers().with_file_system(Arc::new(MemoryFs::default())),
    )
    .expect("runtime")
}

/// A copy reads one path and writes another, so it must hold **both**
/// grants. Gating it on the write alone would let a guest with no read
/// access duplicate a file it cannot see into somewhere it can reach by
/// another route — an exfiltration primitive out of a write-only grant.
#[test]
fn copy_requires_both_file_capabilities() {
    let _g = v8_guard();
    let mut rt = runtime_with_memory_fs();
    rt.expose_ops_for_testing();

    rt.set_capabilities(CapabilitySet::none().with(Capability::FileWrite));
    assert!(
        rt.eval("__ops.fs_copy('/a', '/b')").is_err(),
        "FileWrite alone must not permit a copy"
    );

    rt.set_capabilities(CapabilitySet::none().with(Capability::FileRead));
    assert!(
        rt.eval("__ops.fs_copy('/a', '/b')").is_err(),
        "FileRead alone must not permit a copy"
    );

    // Both together dispatch (and fail on the missing source, not the gate).
    rt.set_capabilities(
        CapabilitySet::none()
            .with(Capability::FileRead)
            .with(Capability::FileWrite),
    );
    let out = eval_async(
        &mut rt,
        "try { await __ops.fs_copy('/a', '/b'); return 'no throw'; } catch (e) { return e.code; }",
    );
    assert_eq!(out, Value::String("ERR_NOT_FOUND".into()));
}

/// Copying a file onto itself has to be refused rather than performed: on the
/// real filesystem the destination is truncated before the source is read, so
/// it emptied the file and reported `0` bytes copied.
#[test]
fn copying_a_file_onto_itself_is_refused() {
    let _g = v8_guard();
    let mut rt = runtime_with_memory_fs();
    rt.expose_ops_for_testing();
    rt.set_capabilities(
        CapabilitySet::none()
            .with(Capability::FileRead)
            .with(Capability::FileWrite),
    );
    let out = eval_async(
        &mut rt,
        "await __ops.fs_write('/a', new TextEncoder().encode('payload'), false); \
         try { await __ops.fs_copy('/a', '/a'); return 'no throw'; } catch (e) { return e.code; }",
    );
    assert_eq!(out, Value::String("ERR_SAME_FILE".into()));

    let survived = eval_async(
        &mut rt,
        "return new TextDecoder().decode(await __ops.fs_read('/a'));",
    );
    assert_eq!(survived, Value::String("payload".into()));
}

/// The read-side and write-side additions land on the gate that matches what
/// they do, rather than all defaulting to one.
#[test]
fn the_new_fs_ops_are_gated_by_what_they_do() {
    let _g = v8_guard();
    let mut rt = runtime_with_memory_fs();
    rt.expose_ops_for_testing();

    rt.set_capabilities(CapabilitySet::none().with(Capability::FileWrite));
    for read_op in ["__ops.fs_real_path('/a')", "__ops.fs_read_link('/a')"] {
        assert!(
            rt.eval(read_op).is_err(),
            "{read_op} must need FileRead, not FileWrite"
        );
    }

    rt.set_capabilities(CapabilitySet::none().with(Capability::FileRead));
    for write_op in [
        "__ops.fs_truncate('/a', 0)",
        "__ops.fs_chmod('/a', 384)",
        // Creating a link stores a string and reads nothing; following one
        // later is a read, and gated where reads are.
        "__ops.fs_symlink('/a', '/b', null)",
        "__ops.fs_make_temp_dir('', 't-')",
        "__ops.fs_make_temp_file('', 't-')",
    ] {
        assert!(
            rt.eval(write_op).is_err(),
            "{write_op} must need FileWrite, not FileRead"
        );
    }
}

/// A WASI instance with one preopen, `/d` → `/p`, and a path as the guest
/// would pass it: bytes copied out of its memory.
const WASI_SETUP: &str = "globalThis.ctx = __ops.wasi_create([['/d', '/p']]);
     globalThis.path = (s) => new TextEncoder().encode(s);";

/// WASI's file calls are behind the same gates as `runtime:fs`: without
/// `FileWrite`, a mutating op is denied before the provider is consulted at
/// all (D272 moved them from `sync_fs_*` into the WASI host).
#[test]
fn wasi_ops_are_capability_gated() {
    let _g = v8_guard();
    let fs = Arc::new(RecordingSyncFs::default());
    let mut rt = runtime_with_sync_fs(fs.clone());
    rt.expose_ops_for_testing();
    rt.eval(WASI_SETUP).unwrap();
    let open_read = "__ops.wasi_path_open_read(ctx, 3, 0, path('x'), 0, 1n << 1n, 0n, 0)";
    let open_write = "__ops.wasi_path_open_write(ctx, 3, 0, path('x'), 1, 1n << 6n, 0n, 0)";
    let mkdir = "__ops.wasi_path_create_directory(ctx, 3, path('d'))";

    // Deny-by-default: nothing granted, so even a read is refused.
    rt.set_capabilities(CapabilitySet::none());
    assert!(
        rt.eval(open_read).is_err(),
        "a read open must need FileRead"
    );

    // FileRead alone permits reading but not mutating.
    rt.set_capabilities(CapabilitySet::none().with(Capability::FileRead));
    let opened = rt.eval(&format!("JSON.stringify({open_read})")).unwrap();
    assert_eq!(
        opened,
        Value::String("[0,4]".into()),
        "errno 0, the first fd after the preopen"
    );
    assert!(rt.eval(mkdir).is_err(), "mkdir must need FileWrite");
    assert!(
        rt.eval(open_write).is_err(),
        "a write open must need FileWrite"
    );

    // The provider saw only the permitted call — pinning the preopen, then the
    // open beneath it. The denials never reached it.
    let calls = fs.calls.lock().unwrap().clone();
    assert_eq!(calls, ["open /p", "open_at x"], "calls: {calls:?}");

    rt.set_capabilities(
        CapabilitySet::none()
            .with(Capability::FileRead)
            .with(Capability::FileWrite),
    );
    assert_eq!(
        rt.eval(mkdir).unwrap(),
        Value::Number(0.0),
        "mkdir is permitted by FileWrite"
    );
}

/// The read-gated open refuses an open that writes, creates or truncates, so
/// the `FileWrite` gate on `wasi_path_open_write` cannot be sidestepped —
/// and the write-gated one does not read with a write grant alone.
#[test]
fn each_open_op_refuses_the_others_work() {
    let _g = v8_guard();
    let fs = Arc::new(RecordingSyncFs::default());
    let mut rt = runtime_with_sync_fs(fs.clone());
    rt.expose_ops_for_testing();
    rt.eval(WASI_SETUP).unwrap();
    rt.set_capabilities(
        CapabilitySet::none()
            .with(Capability::FileRead)
            .with(Capability::FileWrite),
    );
    for (oflags, rights) in [
        ("0", "1n << 6n"),
        ("1", "0n"),
        ("8", "1n << 1n"),
        ("0", "1n << 8n"),
    ] {
        let answer = rt
            .eval(&format!(
                "__ops.wasi_path_open_read(ctx, 3, 0, path('x'), {oflags}, {rights}, 0n, 0)[0]"
            ))
            .unwrap();
        assert_eq!(
            answer,
            Value::Number(76.0),
            "oflags {oflags} rights {rights}"
        );
    }
    let answer = rt
        .eval("__ops.wasi_path_open_write(ctx, 3, 0, path('x'), 0, 1n << 1n, 0n, 0)[0]")
        .unwrap();
    assert_eq!(answer, Value::Number(76.0), "a read through the write gate");
    assert!(
        fs.calls.lock().unwrap().is_empty(),
        "no refused open should have reached the provider"
    );
}

/// With no synchronous filesystem installed, every file call is
/// `ENOTCAPABLE` rather than a panic or a throw.
#[test]
fn wasi_ops_without_a_provider_are_not_capable() {
    let _g = v8_guard();
    let mut rt = runtime();
    rt.expose_ops_for_testing();
    rt.set_capabilities(
        CapabilitySet::none()
            .with(Capability::FileRead)
            .with(Capability::FileWrite),
    );
    rt.eval(WASI_SETUP).unwrap();
    let answer = rt
        .eval("__ops.wasi_path_open_read(ctx, 3, 0, path('x'), 0, 1n << 1n, 0n, 0)[0]")
        .unwrap();
    assert_eq!(answer, Value::Number(76.0));
    let answer = rt
        .eval("__ops.wasi_path_create_directory(ctx, 3, path('d'))")
        .unwrap();
    assert_eq!(answer, Value::Number(76.0));
}
