//! OS-backed [`FileSystem`] for the standalone embedding — tokio file I/O
//! confined to a **root jail** (DECISIONS D25). Every path is resolved against a
//! base directory, then its real location is checked to be inside the
//! canonicalized root; an escape (via `..` or a symlink) is rejected. Reads are
//! gated on `Capability::FileRead` and mutations on `Capability::FileWrite` by
//! `runtime` before any method here runs.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use es_runtime_common::ErrorCode;
use es_runtime_providers::{
    BoxFuture, DirEntry, FileStat, FileSystem, GlobScanOptions, ProviderError, SymlinkKind,
};
use tokio::io::AsyncWriteExt;
use walkdir::WalkDir;

use crate::jail::Jail;
use crate::path;
use crate::path_allowlist::Access;

/// The one glob implementation (`es_runtime::glob`), as a provider error.
fn parse_glob(pattern: &str) -> Result<(globset::GlobMatcher, bool), ProviderError> {
    es_runtime::glob::compile(pattern).map_err(ProviderError::Other)
}

/// A [`FileSystem`] over the real OS, reaching only what its [`Jail`] admits.
pub struct SystemFileSystem {
    jail: Arc<Jail>,
}

impl SystemFileSystem {
    /// A filesystem over a fresh jail: relative paths resolve under `base`, and
    /// every access is confined to `root`. For scope lists, build the [`Jail`]
    /// and use [`with_jail`](Self::with_jail).
    pub fn new(base: impl AsRef<Path>, root: impl AsRef<Path>) -> Self {
        Self::with_jail(Arc::new(Jail::new(base, root)))
    }

    /// A filesystem over `jail`, shared with every other door onto the
    /// filesystem this run opens.
    pub fn with_jail(jail: Arc<Jail>) -> Self {
        SystemFileSystem { jail }
    }

    /// The jail this filesystem resolves through.
    pub fn jail(&self) -> &Arc<Jail> {
        &self.jail
    }
}

fn read_all(anchored: &crate::jail::Anchored) -> Result<Vec<u8>, ProviderError> {
    use std::io::Read;
    let mut file = anchored.open()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|e| other(anchored.shown(), e))?;
    Ok(bytes)
}

/// Every missing-directory candidate below `root`, shortest first.
///
/// `path` is already resolved under `root`. Starting at that root, rather than
/// at the filesystem root, matters for absolute input: `/tmp/project/a/b` must
/// not try to create or authorize `/tmp` on its way to the permitted project.
/// Only a **named** component below `root` is a directory to create.
fn prefixes(path: &Path, root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = root.to_path_buf();
    for component in path
        .strip_prefix(root)
        .expect("a confined path is below one of its permitted roots")
        .components()
    {
        at.push(component.as_os_str());
        if matches!(component, std::path::Component::Normal(_)) {
            out.push(at.to_string_lossy().into_owned());
        }
    }
    out
}

/// Builds a [`FileStat`] from already-read metadata. Shared with the
/// synchronous filesystem so both report identically.
///
/// `is_symlink` is always `false` here: this takes metadata that has already
/// followed links. A caller that needs the distinction stats the link itself.
pub(crate) fn file_stat(md: &std::fs::Metadata) -> FileStat {
    FileStat {
        size: md.len(),
        is_file: md.is_file(),
        is_dir: md.is_dir(),
        is_symlink: false,
        mtime_ms: mtime_ms(md),
    }
}

/// A failure partway through a glob walk, naming the entry under the base the
/// program gave rather than walkdir's absolute path (D141).
fn walk_error(base: &str, base_real: &Path, e: walkdir::Error) -> ProviderError {
    let below = e
        .path()
        .and_then(|at| at.strip_prefix(base_real).ok())
        .map(crate::path::to_slash)
        .filter(|rel| !rel.is_empty());
    let shown = match below {
        Some(rel) => format!("{}/{rel}", base.trim_end_matches('/')),
        None => base.to_string(),
    };
    match e.into_io_error() {
        Some(io) => ProviderError::from_io(format!("glob scan: {shown}"), &io),
        None => ProviderError::Other(format!("glob scan: {shown}: filesystem loop")),
    }
}

/// Every entry below a pinned glob base, links not followed: walked by
/// descriptor on Unix, so the walk stays in the tree the jail checked.
#[cfg(unix)]
fn unfollowed_entries(
    pinned: &crate::jail::Anchored,
    _base: &str,
    _base_real: &Path,
) -> Result<Vec<(PathBuf, bool)>, ProviderError> {
    // A base that is a file has nothing below it — the answer a path walk
    // gives, rather than "not a directory".
    if !pinned.stat()?.is_dir {
        return Ok(Vec::new());
    }
    Ok(pinned
        .walk()?
        .into_iter()
        .map(|(rel, kind)| (rel, kind == rustix::fs::FileType::RegularFile))
        .collect())
}

/// Windows has no `*at` (see the anchor module): the same walk, by path.
#[cfg(not(unix))]
fn unfollowed_entries(
    _pinned: &crate::jail::Anchored,
    base: &str,
    base_real: &Path,
) -> Result<Vec<(PathBuf, bool)>, ProviderError> {
    let mut entries = Vec::new();
    for entry in WalkDir::new(base_real) {
        let entry = entry.map_err(|e| walk_error(base, base_real, e))?;
        let path = entry.path();
        if path == base_real {
            continue;
        }
        let rel = path.strip_prefix(base_real).unwrap_or(path);
        entries.push((rel.to_path_buf(), entry.file_type().is_file()));
    }
    Ok(entries)
}

fn other(p: &str, e: std::io::Error) -> ProviderError {
    ProviderError::from_io(p, &e)
}

/// Copies the file at `from` to `to`, both already pinned, and returns the
/// number of bytes copied.
///
/// Both files are opened by descriptor in the directories the jail checked,
/// and the destination is opened **without** truncating: whether the two are
/// one file is decided from the open descriptors, before a byte of either is
/// touched. `fs::copy` opened the destination truncating before it read the
/// source, so copying a file onto itself emptied it and reported 0 bytes — a
/// silent wipe of the very file being backed up. Deno refuses that call and
/// Node treats it as a no-op; it is refused here, since nothing was copied and
/// there is no honest byte count to resolve with.
fn copy_pinned(
    a: &crate::jail::Anchored,
    b: &crate::jail::Anchored,
    from: &str,
    to: &str,
) -> Result<u64, ProviderError> {
    let mut source = a.open()?;
    let meta = source.metadata().map_err(|e| other(a.shown(), e))?;
    if !meta.is_file() {
        return Err(other(
            a.shown(),
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the source path is not a regular file",
            ),
        ));
    }
    let mut dest = b.open_mode(crate::jail::OpenMode {
        read: false,
        write: true,
        append: false,
        truncate: false,
        create: true,
        create_new: false,
    })?;
    if same_file(&meta, &dest, a, b) {
        return Err(ProviderError::Coded {
            code: ErrorCode::SameFile,
            message: format!(
                "Source and destination paths refer to the same file: copy '{from}' -> '{to}'"
            ),
        });
    }
    dest.set_len(0).map_err(|e| other(b.shown(), e))?;
    // `io::copy` between two files is `copy_file_range`/`sendfile` on Linux,
    // which is what `fs::copy` was doing underneath.
    let copied = std::io::copy(&mut source, &mut dest).map_err(|e| other(a.shown(), e))?;
    // The mode travels with the bytes, as `fs::copy` (and `cp`) carry it.
    dest.set_permissions(meta.permissions())
        .map_err(|e| other(b.shown(), e))?;
    Ok(copied)
}

/// Whether the open source and destination are one file.
///
/// Identity is not path equality: two hardlinks to one inode have different
/// names, and truncating either destroys the other — so on Unix the
/// device/inode pair of the two descriptors decides.
#[cfg(unix)]
fn same_file(
    source: &std::fs::Metadata,
    dest: &std::fs::File,
    _a: &crate::jail::Anchored,
    _b: &crate::jail::Anchored,
) -> bool {
    use std::os::unix::fs::MetadataExt;
    dest.metadata()
        .is_ok_and(|d| d.dev() == source.dev() && d.ino() == source.ino())
}

/// Windows exposes no stable inode through `std`, so canonical-path equality is
/// the whole check there and a hardlinked destination still takes the truncating
/// path.
#[cfg(not(unix))]
fn same_file(
    _source: &std::fs::Metadata,
    _dest: &std::fs::File,
    a: &crate::jail::Anchored,
    b: &crate::jail::Anchored,
) -> bool {
    a.path() == b.path()
}

fn mtime_ms(md: &std::fs::Metadata) -> Option<f64> {
    md.modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs_f64() * 1000.0)
}

impl FileSystem for SystemFileSystem {
    fn read(&self, path: String) -> BoxFuture<Result<Vec<u8>, ProviderError>> {
        let shown = self.jail.spelled(&path);
        // Pinned like a write. A read that follows a swapped component hands
        // the guest the contents of a file outside the jail, which is a smaller
        // catastrophe than writing one and is still a catastrophe.
        let resolved = self.jail.anchored(&path, Access::Read);
        if let Ok(anchored) = &resolved
            && let Ok(md) = std::fs::metadata(anchored.path())
            && md.len() < 64 * 1024
        {
            return Box::pin(std::future::ready(read_all(anchored)));
        }
        Box::pin(async move {
            let anchored = resolved?;
            // Off the runtime thread, which is what `tokio::fs::read` was
            // doing: a large file is a blocking read however it is spelled.
            tokio::task::spawn_blocking(move || read_all(&anchored))
                .await
                .map_err(|e| other(&shown, std::io::Error::other(e)))?
        })
    }

    fn write(
        &self,
        path: String,
        data: Vec<u8>,
        append: bool,
    ) -> BoxFuture<Result<u64, ProviderError>> {
        let shown = self.jail.spelled(&path);
        // Following, as this has always done: `write` through a symlink that is
        // *already there* writes the file it points at, which is what every
        // runtime does and what a symlinked config file needs. `jailed`
        // resolves that link and confines where it lands, so the target is
        // checked — and the `NOFOLLOW` open below is then about a link
        // **swapped in afterwards**, which is a different thing and is refused.
        let resolved = self.jail.anchored(&path, Access::Write);
        let len = data.len() as u64;

        if let Ok(anchored) = &resolved
            && len < 64 * 1024
        {
            let res = (|| -> Result<(), ProviderError> {
                use std::io::Write;
                let mut f = anchored.create(append)?;
                f.write_all(&data).map_err(|e| other(&shown, e))?;
                Ok(())
            })();
            return Box::pin(std::future::ready(res.map(|()| len)));
        }
        Box::pin(async move {
            let anchored = resolved?;
            let file = anchored.create(append)?;
            let mut f = tokio::fs::File::from_std(file);
            f.write_all(&data).await.map_err(|e| other(&shown, e))?;
            // `tokio::fs::File` dispatches writes to the blocking pool and
            // returns before they land, so `write_all` alone leaves the promise
            // resolving over a file that is still empty or half-written — and
            // the `truncate` above has already run, so a reader sees *less* than
            // it would have before the write. Flushing is what makes this
            // method's contract ("resolves to the number of bytes written")
            // true. The sub-64 KiB branch is a synchronous `std::fs` write and
            // was never affected, which is why only large writes tore.
            f.flush().await.map_err(|e| other(&shown, e))?;
            Ok(len)
        })
    }

    // `stat`, `exists` and `readDir` are pinned like `read`: answering through a
    // directory swapped for a link would tell the guest the size of a file, or
    // the names in a directory, outside the jail. Each is a metadata call, so
    // it runs now rather than on the blocking pool.
    fn stat(&self, path: String) -> BoxFuture<Result<FileStat, ProviderError>> {
        let result = self
            .jail
            .anchored(&path, Access::Read)
            .and_then(|anchored| anchored.stat());
        Box::pin(std::future::ready(result))
    }

    fn exists(&self, path: String) -> BoxFuture<Result<bool, ProviderError>> {
        let result = match self.jail.anchored(&path, Access::Read) {
            // A path the jail refuses does not exist, as far as this run can
            // tell — the answer it has always given.
            Err(_) => Ok(false),
            Ok(anchored) => match anchored.stat() {
                Ok(_) => Ok(true),
                Err(e) if e.code() == Some(ErrorCode::NotFound) => Ok(false),
                Err(e) => Err(e),
            },
        };
        Box::pin(std::future::ready(result))
    }

    fn read_dir(&self, path: String) -> BoxFuture<Result<Vec<DirEntry>, ProviderError>> {
        let result = self
            .jail
            .anchored(&path, Access::Read)
            .and_then(|anchored| anchored.list());
        Box::pin(std::future::ready(result))
    }

    fn mkdir(&self, path: String, recursive: bool) -> BoxFuture<Result<(), ProviderError>> {
        // `create_dir_all` resolves the whole path once and then creates along
        // it, which is a fresh lookup per level with a window at each. Every
        // level is jailed and pinned separately instead — `a`, then `a/b`, then
        // `a/b/c` — so each directory is created inside a parent that was
        // checked a moment earlier and is still open.
        //
        // One at a time, and **in order**: a step cannot be resolved before the
        // step above it exists, so these are not gathered up front.
        let result = (|| -> Result<(), ProviderError> {
            let steps = match recursive {
                true => {
                    let target = self.jail.jailed(&path, Access::Write)?;
                    let root = self
                        .jail
                        .roots(Access::Write)
                        .iter()
                        .filter(|root| target.starts_with(root))
                        .max_by_key(|root| root.components().count())
                        .expect("a jailed path is below one of its permitted roots");
                    let steps = prefixes(&target, root);
                    // No named component at all — `.`, `/`, `data/..`. Nothing
                    // to create; resolve the path itself so the root-mutation
                    // refusal remains an error rather than reporting success.
                    if steps.is_empty() {
                        vec![path.clone()]
                    } else {
                        steps
                    }
                }
                false => vec![path.clone()],
            };
            for step in &steps {
                // Each level is an absolute path built here, not one the
                // program wrote, so a failure names the path it did write.
                match self
                    .jail
                    .anchored_nofollow_as(step, &path, Access::Write)?
                    .mkdir()
                {
                    Ok(()) => {}
                    // "Creates missing parents and succeeds if it already
                    // exists" is what `recursive` means, at the last level as
                    // much as the ones above it — but only when what is there
                    // is a **directory**. A file in the way is the failure
                    // `create_dir_all` reports, and telling the two apart needs
                    // the last component resolved, which is what `anchored`
                    // does and `anchored_nofollow` deliberately does not.
                    Err(e) if recursive && e.code() == Some(ErrorCode::AlreadyExists) => {
                        if !self
                            .jail
                            .anchored_as(step, &path, Access::Write)?
                            .is_dir()?
                        {
                            return Err(e);
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        })();
        Box::pin(std::future::ready(result))
    }

    fn remove(&self, path: String, recursive: bool) -> BoxFuture<Result<(), ProviderError>> {
        // Not `jailed`: removing a symlink removes the link, so the final
        // component must not be resolved — otherwise `remove("link")` would be
        // a decision about the file at the other end of it.
        let resolved = self.jail.anchored_nofollow(&path, Access::Write);
        Box::pin(async move {
            let anchored = resolved?;
            if anchored.is_dir()? {
                if recursive {
                    anchored.remove_tree()
                } else {
                    anchored.unlink(true)
                }
            } else {
                anchored.unlink(false)
            }
        })
    }

    fn rename(&self, from: String, to: String) -> BoxFuture<Result<(), ProviderError>> {
        // Both ends pinned, and neither final component resolved: renaming a
        // symlink moves the link.
        let from_r = self.jail.anchored_nofollow(&from, Access::Write);
        let to_r = self.jail.anchored_nofollow(&to, Access::Write);
        Box::pin(async move {
            let (a, b) = (from_r?, to_r?);
            a.rename_to(&b)
        })
    }

    fn copy(&self, from: String, to: String) -> BoxFuture<Result<u64, ProviderError>> {
        // Both ends pinned **now**, while the call is being made. The copy
        // itself happens later, on the blocking pool — and a copy that named
        // its files by path then was the one jailed operation a guest could
        // point outside the root: `copy("d/x", …)`, then `rename("d", …)` and
        // `symlink(outside, "d")` in the same tick, and the copy followed the
        // new `d`. Holding the directories that were checked means it reads
        // and writes there, whatever the names point at by the time it runs.
        let from_r = self.jail.anchored(&from, Access::Read);
        let to_r = self.jail.anchored(&to, Access::Write);
        Box::pin(async move {
            let (a, b) = (from_r?, to_r?);
            tokio::task::spawn_blocking(move || copy_pinned(&a, &b, &from, &to))
                .await
                .map_err(|e| ProviderError::Other(e.to_string()))?
        })
    }

    fn real_path(&self, path: String) -> BoxFuture<Result<String, ProviderError>> {
        let shown = self.jail.spelled(&path);
        let resolved = self.jail.jailed(&path, Access::Read);
        let roots = self.jail.roots(Access::Read).to_vec();
        Box::pin(async move {
            let p = resolved?;
            // `jailed` already canonicalizes what exists, but a path whose tail
            // does not exist is reattached literally — so canonicalize again and
            // re-check. Answering with a real location outside the jail would
            // defeat the point of the jail.
            let real = crate::path::canonicalize_async(&p)
                .await
                .map_err(|e| other(&shown, e))?;
            let real =
                crate::jail::confine(&real, &roots).map_err(|refused| refused.named(&shown))?;
            Ok(real.to_string_lossy().into_owned())
        })
    }

    fn working_dir_from_base(&self) -> Option<String> {
        self.jail.root_from_base()
    }

    fn read_link(&self, path: String) -> BoxFuture<Result<String, ProviderError>> {
        // Not `jailed`: that would resolve the link being asked about.
        let resolved = self.jail.anchored_nofollow(&path, Access::Read);
        Box::pin(async move {
            // The stored target, verbatim — it may be relative, and may not
            // exist. Not jailed, because it is data read out of the link rather
            // than a path being accessed; `real_path` is what resolves it, and
            // that is jailed.
            let target = resolved?.read_link()?;
            Ok(target.to_string_lossy().into_owned())
        })
    }

    fn symlink(
        &self,
        target: String,
        path: String,
        kind: Option<SymlinkKind>,
    ) -> BoxFuture<Result<(), ProviderError>> {
        #[cfg(not(unix))]
        let shown = self.jail.spelled(&path);
        // Not `jailed`: the link does not exist yet, and where one *does* the
        // call is about to fail with EEXIST — following it to decide where it
        // may be created would be answering about the wrong file either way.
        let resolved = self.jail.anchored_nofollow(&path, Access::Write);
        Box::pin(async move {
            let link = resolved?;
            // The target is **data**, not a path being accessed: it is what
            // `read_link` hands back, verbatim, and it may be relative, may not
            // exist, and may name somewhere outside the jail. Reading *through*
            // the link later goes through the jail like everything else, so a
            // link that points out is one the guest cannot follow.
            let target_path = PathBuf::from(&target);
            #[cfg(unix)]
            {
                // One kind of symlink here; `kind` is Windows' question.
                let _ = kind;
                link.symlink_to(&target_path)
            }
            #[cfg(not(unix))]
            {
                // Windows picks the kind at creation, and it is decided by what
                // the **caller said**, with a file link when they said nothing.
                // Node's default, and Deno's requirement to name `dir`
                // explicitly. Deliberately not inferred by looking at the
                // target: the target is unjailed data, so that would be a
                // metadata read at an arbitrary path for a caller who may hold
                // only `FileWrite`.
                match kind.unwrap_or(SymlinkKind::File) {
                    SymlinkKind::Dir => tokio::fs::symlink_dir(&target_path, link.path()).await,
                    SymlinkKind::File => tokio::fs::symlink_file(&target_path, link.path()).await,
                }
                .map_err(|e| other(&shown, e))
            }
        })
    }

    fn truncate(&self, path: String, len: u64) -> BoxFuture<Result<(), ProviderError>> {
        // Follows an existing link, like `write`: the file at the end of it is
        // the file whose length this is about.
        let resolved = self.jail.anchored(&path, Access::Write);
        Box::pin(async move { resolved?.truncate(len) })
    }

    fn chmod(&self, path: String, mode: u32) -> BoxFuture<Result<(), ProviderError>> {
        #[cfg(unix)]
        {
            // Follows an existing link, as it always has and as Node does —
            // a symlink has no permission bits of its own worth setting, so
            // the mode is about the file at the other end.
            let resolved = self.jail.anchored(&path, Access::Write);
            Box::pin(async move { resolved?.chmod(mode) })
        }
        #[cfg(not(unix))]
        {
            let shown = self.jail.spelled(&path);
            let resolved = self.jail.jailed(&path, Access::Write);
            Box::pin(async move {
                let p = resolved?;
                // Windows has no mode bits — only a read-only flag. Honour the
                // owner-write bit and nothing else, which is the whole of what
                // the platform can represent (the same mapping Node makes).
                let mut perms = tokio::fs::metadata(&p)
                    .await
                    .map_err(|e| other(&shown, e))?
                    .permissions();
                perms.set_readonly(mode & 0o200 == 0);
                tokio::fs::set_permissions(&p, perms)
                    .await
                    .map_err(|e| other(&shown, e))
            })
        }
    }

    fn make_temp_dir(
        &self,
        dir: String,
        prefix: String,
    ) -> BoxFuture<Result<String, ProviderError>> {
        // The name is unpredictable — a guessable temp name in a shared
        // directory is a symlink-attack invitation, and not something each
        // caller should have to get right — and it is created exclusively,
        // inside the directory that was checked and is still held open. The
        // guest owns it from here, as with any directory it created.
        let result = self
            .jail
            .temp_base(&dir, Access::Write)
            .and_then(|base| base.make_temp(&prefix, true))
            .map(|made| made.to_string_lossy().into_owned());
        Box::pin(std::future::ready(result))
    }

    fn make_temp_file(
        &self,
        dir: String,
        prefix: String,
    ) -> BoxFuture<Result<String, ProviderError>> {
        let result = self
            .jail
            .temp_base(&dir, Access::Write)
            .and_then(|base| base.make_temp(&prefix, false))
            .map(|made| made.to_string_lossy().into_owned());
        Box::pin(std::future::ready(result))
    }

    fn open_tree(
        &self,
        path: String,
    ) -> BoxFuture<Result<Arc<dyn es_runtime_providers::Tree>, ProviderError>> {
        let jail = self.jail.clone();
        let make = self.mkdir(path.clone(), true);
        Box::pin(async move {
            // Pin it if it is there; otherwise create it the way `mkdir` does,
            // one jailed level at a time, and pin what was created.
            let pinned = {
                let (jail, path) = (jail.clone(), path.clone());
                tokio::task::spawn_blocking(move || jail.open_tree(&path, Access::Write))
                    .await
                    .map_err(|e| ProviderError::Other(e.to_string()))?
            };
            let tree = match pinned {
                Err(error) if error.code() == Some(ErrorCode::NotFound) => {
                    make.await?;
                    tokio::task::spawn_blocking(move || jail.open_tree(&path, Access::Write))
                        .await
                        .map_err(|e| ProviderError::Other(e.to_string()))??
                }
                other => other?,
            };
            Ok(Arc::new(tree) as Arc<dyn es_runtime_providers::Tree>)
        })
    }

    fn glob_match(&self, pattern: &str, path: &str) -> Result<bool, ProviderError> {
        let (matcher, negated) = parse_glob(pattern)?;
        Ok(negated ^ matcher.is_match(path))
    }

    fn glob_scan(
        &self,
        base: String,
        pattern: String,
        opts: GlobScanOptions,
    ) -> BoxFuture<Result<Vec<String>, ProviderError>> {
        // Pinned now, like every other read: the default walk lists the
        // directory that was checked, by descriptor, so a base or a
        // subdirectory swapped for a link while it runs cannot redirect it.
        let resolved = self.jail.anchored(&base, Access::Read);
        let roots = self.jail.roots(Access::Read).to_vec();
        let allow_read = self.jail.allow_read();
        Box::pin(async move {
            let pinned = resolved?;
            let base_real = pinned.path().to_path_buf();
            let (matcher, negated) = parse_glob(&pattern)?;
            // Every entry below the base, as (relative path, is a file).
            let entries: Vec<(PathBuf, bool)> = if opts.follow_symlinks {
                // Opted in: follow links, but drop any entry whose real path
                // leaves the jail or the scope list — listing a name is a read
                // either way. That per-entry check is what keeps this walk
                // honest, so it can stay a path walk.
                let mut entries = Vec::new();
                for entry in WalkDir::new(&base_real).follow_links(true) {
                    let entry = entry.map_err(|e| walk_error(&base, &base_real, e))?;
                    let path = entry.path();
                    if path == base_real {
                        continue; // skip the base itself
                    }
                    let left = path::canonicalize(path)
                        .map(|real| {
                            !roots.iter().any(|root| path::within_root(&real, root))
                                || allow_read.as_ref().is_some_and(|a| !a.permits(&real))
                        })
                        .unwrap_or(false);
                    if left {
                        continue; // a followed link left what this run may read
                    }
                    let rel = path.strip_prefix(&base_real).unwrap_or(path);
                    entries.push((rel.to_path_buf(), entry.file_type().is_file()));
                }
                entries
            } else {
                unfollowed_entries(&pinned, &base, &base_real)?
            };
            let mut out = Vec::new();
            for (rel, is_file) in entries {
                let rel_str = crate::path::to_slash(&rel);
                if !opts.dot && rel_str.split('/').any(|c| c.starts_with('.')) {
                    continue;
                }
                if opts.only_files && !is_file {
                    continue;
                }
                if negated ^ matcher.is_match(&rel_str) {
                    out.push(if opts.absolute {
                        base_real.join(&rel).to_string_lossy().into_owned()
                    } else {
                        rel_str
                    });
                }
            }
            Ok(out)
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::path_allowlist::PathAllowlist;

    /// A jail whose reads are scoped to `data/` and writes to `out/`.
    fn scoped_jail(name: &str) -> (std::path::PathBuf, SystemFileSystem) {
        let (root, _) = jail(name);
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(root.join("out")).unwrap();
        let fs = SystemFileSystem::with_jail(Arc::new(
            Jail::new(&root, &root)
                .with_read_allowlist(PathAllowlist::parse(["data"], &root).unwrap())
                .with_write_allowlist(PathAllowlist::parse(["out"], &root).unwrap()),
        ));
        (root, fs)
    }

    /// A bundle at `dist/server.js` reads `public/index.html`, which lands at
    /// `dist/public/index.html`. Naming only what it wrote made a denial look
    /// like `--allow-read=public` not covering its own subtree; the error now
    /// says where the path went, in the spelling a grant would use.
    #[tokio::test]
    async fn an_error_from_a_bundle_below_the_root_says_where_its_path_landed() {
        let (root, _) = jail("spelled-bundle");
        std::fs::create_dir_all(root.join("dist")).unwrap();
        std::fs::create_dir_all(root.join("public")).unwrap();
        std::fs::write(root.join("public/index.html"), b"<p>").unwrap();
        let base = root.join("dist");

        let scoped = SystemFileSystem::with_jail(Arc::new(
            Jail::new(&base, &root)
                .with_read_allowlist(PathAllowlist::parse(["public"], &root).unwrap()),
        ));
        let denied = scoped.read("public/index.html".into()).await.unwrap_err();
        assert_eq!(denied.code(), Some(ErrorCode::PermissionDenied), "{denied}");
        assert_eq!(
            denied.to_string(),
            "public/index.html (dist/public/index.html in the project) \
             is not an allowed path (read)"
        );
        // The grant does cover its subtree, spelled from where the bundle is.
        assert_eq!(
            scoped.read("../public/index.html".into()).await.unwrap(),
            b"<p>"
        );

        let open = SystemFileSystem::new(&base, &root);
        let missing = open.read("public/index.html".into()).await.unwrap_err();
        assert_eq!(missing.code(), Some(ErrorCode::NotFound), "{missing}");
        assert!(
            missing
                .to_string()
                .starts_with("public/index.html (dist/public/index.html in the project):"),
            "{missing}"
        );
        let missing = open.stat("./public/x.css".into()).await.err().unwrap();
        assert!(
            missing
                .to_string()
                .starts_with("./public/x.css (dist/public/x.css in the project):"),
            "{missing}"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    /// Nothing is added where it would say nothing new — an entry at the root,
    /// an absolute path — or where it would say something D141 keeps out of
    /// errors: how far a path that leaves the root went.
    #[tokio::test]
    async fn the_landing_is_left_out_where_it_adds_nothing_or_leaves_the_root() {
        let (root, _) = jail("spelled-plain");
        std::fs::create_dir_all(root.join("dist")).unwrap();

        let at_root = SystemFileSystem::new(&root, &root);
        let err = at_root.read("public/a.txt".into()).await.unwrap_err();
        assert!(err.to_string().starts_with("public/a.txt:"), "{err}");

        let below = SystemFileSystem::new(root.join("dist"), &root);
        // Climbing out of the base but not the root is still in the project.
        let err = below.read("../a.txt".into()).await.unwrap_err();
        assert!(
            err.to_string()
                .starts_with("../a.txt (a.txt in the project):"),
            "{err}"
        );
        let err = below.read("../../outside.txt".into()).await.unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::JailEscape), "{err}");
        assert!(!err.to_string().contains("in the project"), "{err}");
        let absolute = root.join("dist/none.txt").to_string_lossy().into_owned();
        let err = below.read(absolute.clone()).await.unwrap_err();
        assert!(!err.to_string().contains("in the project"), "{err}");
        std::fs::remove_dir_all(&root).ok();
    }

    /// `base.join("")` is `base`, so an empty path used to resolve to the root
    /// jail — and `remove("", { recursive: true })` deleted the whole project.
    #[tokio::test]
    async fn an_empty_path_is_refused_rather_than_resolving_to_the_root() {
        let (root, fs) = jail("empty-path");
        std::fs::write(root.join("keep.txt"), b"data").unwrap();
        for err in [
            fs.remove(String::new(), true).await.unwrap_err(),
            fs.chmod(String::new(), 0o000).await.unwrap_err(),
            fs.write(String::new(), b"x".to_vec(), false)
                .await
                .unwrap_err(),
            fs.truncate(String::new(), 0).await.unwrap_err(),
            fs.mkdir(String::new(), false).await.unwrap_err(),
            fs.rename(String::new(), String::new()).await.unwrap_err(),
            fs.stat(String::new())
                .await
                .err()
                .expect("empty path must not stat"),
        ] {
            assert_eq!(err.code(), Some(ErrorCode::InvalidPath), "{err}");
        }
        // The root and its contents are untouched.
        assert!(root.join("keep.txt").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    /// `.`, `./` and `data/..` all legitimately resolve to the root. Reading
    /// them is ordinary; mutating the root is never a coherent request from
    /// inside the jail, and destroys the sandbox the guest runs in.
    #[tokio::test]
    async fn mutating_the_root_itself_is_refused_however_it_is_spelled() {
        let (root, fs) = jail("root-mutation");
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::write(root.join("data/db.txt"), b"important").unwrap();
        let root_str = root.to_string_lossy().to_string();
        for spelling in [".", "./", "data/..", root_str.as_str()] {
            let err = fs.remove(spelling.into(), true).await.unwrap_err();
            assert_eq!(
                err.code(),
                Some(ErrorCode::InvalidPath),
                "remove {spelling}: {err}"
            );
            let err = fs.chmod(spelling.into(), 0o000).await.unwrap_err();
            assert_eq!(
                err.code(),
                Some(ErrorCode::InvalidPath),
                "chmod {spelling}: {err}"
            );
            let err = fs
                .rename(spelling.into(), "moved".into())
                .await
                .unwrap_err();
            assert_eq!(
                err.code(),
                Some(ErrorCode::InvalidPath),
                "rename {spelling}: {err}"
            );
        }
        assert_eq!(
            std::fs::read(root.join("data/db.txt")).unwrap(),
            b"important"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    /// The guard is on the resolved *target*, so it must not catch reads of the
    /// root, nor writes to entries directly inside it.
    #[tokio::test]
    async fn reading_the_root_and_writing_inside_it_still_work() {
        let (root, fs) = jail("root-still-usable");
        std::fs::write(root.join("there.txt"), b"x").unwrap();
        assert!(fs.stat(".".into()).await.unwrap().is_dir);
        assert_eq!(fs.read_dir(".".into()).await.unwrap().len(), 1);
        assert_eq!(
            fs.real_path(".".into()).await.unwrap(),
            path::canonicalize(&root).unwrap().to_string_lossy()
        );
        // A new entry in the root resolves to `root/<name>`, not to `root`.
        fs.write("fresh.txt".into(), b"ok".to_vec(), false)
            .await
            .unwrap();
        fs.mkdir("sub".into(), false).await.unwrap();
        fs.remove("fresh.txt".into(), false).await.unwrap();
        // Temp entries default to the base directory and must keep working.
        assert!(
            !fs.make_temp_dir(String::new(), String::new())
                .await
                .unwrap()
                .is_empty()
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_read_outside_the_read_list_is_refused() {
        let (root, fs) = scoped_jail("scoped-read");
        std::fs::write(root.join("data/ok.txt"), b"fine").unwrap();
        std::fs::write(root.join("secrets.env"), b"TOKEN=1").unwrap();
        assert_eq!(fs.read("data/ok.txt".into()).await.unwrap(), b"fine");
        let err = fs.read("secrets.env".into()).await.unwrap_err();
        // A scoped denial, not a jail escape: the path is inside the root, it
        // is simply not one this run may read.
        assert_eq!(err.code(), Some(ErrorCode::PermissionDenied), "{err}");
    }

    #[tokio::test]
    async fn a_write_outside_the_write_list_is_refused() {
        let (root, fs) = scoped_jail("scoped-write");
        fs.write("out/report.json".into(), b"{}".to_vec(), false)
            .await
            .unwrap();
        let err = fs
            .write("data/ok.txt".into(), b"x".to_vec(), false)
            .await
            .unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::PermissionDenied), "{err}");
        // Nothing was created on the refused path: the check precedes the open.
        assert!(!root.join("data/ok.txt").exists());
    }

    #[tokio::test]
    async fn read_and_write_are_separate_lists() {
        // Being allowed to write somewhere is not being allowed to read it.
        let (root, fs) = scoped_jail("scoped-separate");
        std::fs::write(root.join("out/written.txt"), b"x").unwrap();
        assert!(fs.read("out/written.txt".into()).await.is_err());
        assert!(
            fs.write("data/x.txt".into(), b"x".to_vec(), false)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_symlink_cannot_walk_out_of_the_read_list() {
        // The whole reason the check runs after canonicalization: the name
        // `data/escape/secrets.env` is inside the list, the file is not.
        let (root, fs) = scoped_jail("scoped-symlink");
        std::fs::write(root.join("secrets.env"), b"TOKEN=1").unwrap();
        std::os::unix::fs::symlink(&root, root.join("data/escape")).unwrap();
        let err = fs.read("data/escape/secrets.env".into()).await.unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::PermissionDenied), "{err}");
    }

    #[tokio::test]
    async fn a_named_path_outside_the_jail_is_added_to_it() {
        // D54: inside the jail a scope list narrows; outside it, a named path
        // *adds* that subtree. This is how a server reads a TLS certificate the
        // project root does not contain.
        let (root, _) = jail("scoped-outside");
        let granted = root.parent().unwrap().join("granted-certs");
        let _ = std::fs::remove_dir_all(&granted);
        std::fs::create_dir_all(&granted).unwrap();
        std::fs::write(granted.join("cert.pem"), b"PEM").unwrap();
        let granted = crate::path::canonicalize(&granted).unwrap();

        let fs =
            SystemFileSystem::with_jail(Arc::new(Jail::new(&root, &root).with_read_allowlist(
                PathAllowlist::parse([granted.to_string_lossy()], &root).unwrap(),
            )));
        let read = fs
            .read(granted.join("cert.pem").to_string_lossy().into_owned())
            .await
            .unwrap();
        assert_eq!(read, b"PEM");
    }

    /// A granted file outside the jail and the directory it sits in, for the
    /// D243 tests: `(root, dir, file)`, the file holding `PEM` and a sibling
    /// beside it.
    fn granted_file(name: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let (root, _) = jail(name);
        let dir = root.parent().unwrap().join(format!("{name}-outside"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("key.pem"), b"PEM").unwrap();
        std::fs::write(dir.join("sibling.pem"), b"nope").unwrap();
        let dir = crate::path::canonicalize(&dir).unwrap();
        (root, dir.clone(), dir.join("key.pem"))
    }

    fn path_str(p: &std::path::Path) -> String {
        p.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn a_granted_file_outside_the_jail_is_readable_and_nothing_beside_it() {
        // D243: it was accepted, then every read failed with ENOTDIR — the jail
        // pinned each root as a directory.
        let (root, dir, file) = granted_file("file-grant-read");
        let fs = SystemFileSystem::with_jail(Arc::new(
            Jail::new(&root, &root)
                .with_read_allowlist(PathAllowlist::parse([path_str(&file)], &root).unwrap()),
        ));
        assert_eq!(fs.read(path_str(&file)).await.unwrap(), b"PEM");
        for refused in [dir.join("sibling.pem"), dir.clone()] {
            let err = fs.read(path_str(&refused)).await.unwrap_err();
            assert_eq!(
                err.code(),
                Some(ErrorCode::JailEscape),
                "{refused:?}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn a_granted_file_outside_the_jail_is_writable_and_creatable() {
        // D243: writing it was refused as mutating a root, and creating it as
        // escaping the jail, since only its existing parent was judged.
        let (root, dir, file) = granted_file("file-grant-write");
        let new = dir.join("app.log");
        let fs =
            SystemFileSystem::with_jail(Arc::new(Jail::new(&root, &root).with_write_allowlist(
                PathAllowlist::parse([path_str(&file), path_str(&new)], &root).unwrap(),
            )));
        fs.write(path_str(&file), b"rotated".to_vec(), false)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"rotated");
        fs.write(path_str(&new), b"first".to_vec(), false)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&new).unwrap(), b"first");
        let err = fs
            .write(path_str(&dir.join("sibling.pem")), b"x".to_vec(), false)
            .await
            .unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::JailEscape), "{err}");
        assert_eq!(std::fs::read(dir.join("sibling.pem")).unwrap(), b"nope");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_put_where_a_granted_file_will_be_is_not_followed() {
        // A file granted before it exists is a literal path; whoever creates a
        // symlink there must not be able to aim the write somewhere else.
        let (root, dir, _) = granted_file("file-grant-link");
        let target = dir.join("sibling.pem");
        let late = dir.join("late.log");
        let fs = SystemFileSystem::with_jail(Arc::new(
            Jail::new(&root, &root)
                .with_write_allowlist(PathAllowlist::parse([path_str(&late)], &root).unwrap()),
        ));
        std::os::unix::fs::symlink(&target, &late).unwrap();
        assert!(
            fs.write(path_str(&late), b"pwned".to_vec(), false)
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"nope");
    }

    #[tokio::test]
    async fn only_the_named_path_is_added_and_only_for_its_own_access() {
        // The boundary is still a boundary: a sibling of the granted directory
        // is as unreachable as it ever was, and a *read* grant never makes its
        // subtree writable.
        let (root, _) = jail("scoped-outside-bounds");
        let parent = root.parent().unwrap().to_path_buf();
        let granted = parent.join("granted-only");
        let _ = std::fs::remove_dir_all(&granted);
        std::fs::create_dir_all(&granted).unwrap();
        std::fs::write(granted.join("cert.pem"), b"PEM").unwrap();
        std::fs::write(parent.join("sibling.txt"), b"nope").unwrap();
        let granted = crate::path::canonicalize(&granted).unwrap();

        let fs =
            SystemFileSystem::with_jail(Arc::new(Jail::new(&root, &root).with_read_allowlist(
                PathAllowlist::parse([granted.to_string_lossy()], &root).unwrap(),
            )));
        // A sibling of the granted path was never named.
        let err = fs
            .read(
                crate::path::canonicalize(parent.join("sibling.txt"))
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::JailEscape), "{err}");

        // And reading it is not writing it: two flags, two grants.
        let err = fs
            .write(
                granted.join("cert.pem").to_string_lossy().into_owned(),
                b"replaced".to_vec(),
                false,
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::JailEscape), "{err}");
    }

    #[tokio::test]
    async fn an_unscoped_filesystem_reaches_the_whole_jail() {
        let (root, fs) = jail("unscoped");
        std::fs::write(root.join("anywhere.txt"), b"ok").unwrap();
        assert_eq!(fs.read("anywhere.txt".into()).await.unwrap(), b"ok");
    }

    /// A fresh empty jail rooted at its own temp directory, plus a `SystemFileSystem`
    /// based there. Named per test so cases cannot collide.
    fn jail(name: &str) -> (std::path::PathBuf, SystemFileSystem) {
        let root = std::env::temp_dir().join(format!("esrun-fs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let fs = SystemFileSystem::new(&root, &root);
        (root, fs)
    }

    #[tokio::test]
    async fn recursive_mkdir_creates_nested_relative_and_absolute_paths() {
        let (root, fs) = jail("recursive-mkdir");

        // Relative paths, including a leading current-directory component,
        // create every missing level and may be requested again.
        fs.mkdir("./relative/one/two".into(), true).await.unwrap();
        fs.mkdir("relative/one/two".into(), true).await.unwrap();
        assert!(root.join("relative/one/two").is_dir());

        // An absolute path below the jail used to begin its walk at `/`, then
        // fail before reaching the permitted root. It must begin at the jail.
        let absolute = root.join("absolute/one/two");
        fs.mkdir(absolute.to_string_lossy().into_owned(), true)
            .await
            .unwrap();
        assert!(absolute.is_dir());

        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn recursive_mkdir_fails_when_a_file_blocks_the_path() {
        let (root, fs) = jail("recursive-mkdir-file");
        std::fs::write(root.join("file"), b"not a directory").unwrap();

        let err = fs.mkdir("file/child".into(), true).await.unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::AlreadyExists), "{err}");
        assert!(!root.join("file/child").exists());

        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_write_is_readable_in_full_the_moment_it_resolves() {
        // Over 64 KiB `write` takes the async path, which used to resolve while
        // the bytes were still in flight: the read below saw 0 bytes, or a
        // prefix, in most attempts. Repeated because it was a race, and one
        // lucky pass would have hidden it.
        let (root, fs) = jail("write-visibility");
        let data = vec![b'x'; 260_000];
        for attempt in 0..20 {
            let name = format!("big-{attempt}.bin");
            let n = fs.write(name.clone(), data.clone(), false).await.unwrap();
            assert_eq!(n, data.len() as u64);
            assert_eq!(
                fs.read(name.clone()).await.unwrap().len(),
                data.len(),
                "attempt {attempt}: write() resolved over a file that was not written yet",
            );
            // Not just through this provider: the file itself is complete.
            assert_eq!(std::fs::metadata(root.join(&name)).unwrap().len(), 260_000);
        }
    }

    #[tokio::test]
    async fn an_appended_write_is_also_complete_when_it_resolves() {
        let (_root, fs) = jail("append-visibility");
        let chunk = vec![b'y'; 100_000];
        for i in 1..=3 {
            fs.write("log.bin".into(), chunk.clone(), true)
                .await
                .unwrap();
            assert_eq!(fs.read("log.bin".into()).await.unwrap().len(), 100_000 * i);
        }
    }

    #[tokio::test]
    async fn copy_duplicates_a_file_and_reports_its_size() {
        let (root, fs) = jail("copy");
        std::fs::write(root.join("src.txt"), b"hello world").unwrap();
        let n = fs.copy("src.txt".into(), "dst.txt".into()).await.unwrap();
        assert_eq!(n, 11);
        assert_eq!(std::fs::read(root.join("dst.txt")).unwrap(), b"hello world");
    }

    #[tokio::test]
    async fn copy_refuses_a_destination_outside_the_jail() {
        let (root, fs) = jail("copy-escape");
        std::fs::write(root.join("src.txt"), b"secret").unwrap();
        let err = fs
            .copy("src.txt".into(), "../escaped.txt".into())
            .await
            .unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::JailEscape), "{err}");
    }

    /// `fs::copy` truncates the destination before reading the source, so a file
    /// copied onto itself came back empty and the call reported success with 0
    /// bytes — the backup wiped the original.
    #[tokio::test]
    async fn copying_a_file_onto_itself_is_refused_rather_than_emptying_it() {
        let (root, fs) = jail("copy-self");
        std::fs::write(root.join("a.txt"), b"hello world").unwrap();

        let err = fs.copy("a.txt".into(), "a.txt".into()).await.unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::SameFile), "{err}");
        assert_eq!(
            std::fs::read(root.join("a.txt")).unwrap(),
            b"hello world",
            "the file must be untouched",
        );

        // Same file reached by a different spelling — `jailed` canonicalizes, so
        // this is the equal-paths case rather than the inode one.
        let err = fs.copy("a.txt".into(), "./a.txt".into()).await.unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::SameFile), "{err}");
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"hello world");
    }

    /// Two hardlinks to one inode have different paths, so path equality alone
    /// would let the copy through — and truncating either empties both.
    #[cfg(unix)]
    #[tokio::test]
    async fn copying_between_hardlinks_to_one_inode_is_refused() {
        let (root, fs) = jail("copy-hardlink");
        std::fs::write(root.join("a.txt"), b"hello world").unwrap();
        std::fs::hard_link(root.join("a.txt"), root.join("b.txt")).unwrap();

        let err = fs.copy("a.txt".into(), "b.txt".into()).await.unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::SameFile), "{err}");
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"hello world");
    }

    /// The guard must not cost ordinary copies their overwrite behaviour: two
    /// distinct files that merely hold the same bytes are not the same file.
    #[tokio::test]
    async fn copy_still_overwrites_a_distinct_destination() {
        let (root, fs) = jail("copy-overwrite");
        std::fs::write(root.join("src.txt"), b"new").unwrap();
        std::fs::write(root.join("dst.txt"), b"old contents").unwrap();

        let n = fs.copy("src.txt".into(), "dst.txt".into()).await.unwrap();
        assert_eq!(n, 3);
        assert_eq!(std::fs::read(root.join("dst.txt")).unwrap(), b"new");
    }

    /// `file.txt/` is not `file.txt`: POSIX reads a trailing separator as "this
    /// name must be a directory", and the kernel refuses it with `ENOTDIR` —
    /// which is what Node and Bun surface, because they hand the path over
    /// untouched. Resolution here canonicalizes, and canonicalizing drops the
    /// separator, so every operation but `readDir` treated the two as the same
    /// path and read, wrote and stat'd the file anyway.
    #[tokio::test]
    async fn a_trailing_separator_on_a_file_is_refused() {
        let (root, fs) = jail("trailing-slash");
        std::fs::write(root.join("file.txt"), b"contents").unwrap();

        for err in [
            fs.read("file.txt/".into()).await.unwrap_err(),
            fs.stat("file.txt/".into())
                .await
                .err()
                .expect("stat must refuse it"),
            fs.write("file.txt/".into(), b"X".to_vec(), false)
                .await
                .unwrap_err(),
            fs.remove("file.txt/".into(), false).await.unwrap_err(),
            fs.rename("file.txt/".into(), "other.txt".into())
                .await
                .unwrap_err(),
            fs.copy("file.txt/".into(), "copy.txt".into())
                .await
                .unwrap_err(),
        ] {
            assert_eq!(err.code(), Some(ErrorCode::NotDirectory), "{err}");
        }

        assert_eq!(
            std::fs::read(root.join("file.txt")).unwrap(),
            b"contents",
            "a refused write must not have touched the file",
        );
    }

    /// A symlink to a file is the same case: the trailing separator forces the
    /// link to be followed, and what it names is still not a directory.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_trailing_separator_through_a_symlink_to_a_file_is_refused() {
        let (root, fs) = jail("trailing-slash-link");
        std::fs::write(root.join("file.txt"), b"contents").unwrap();
        std::os::unix::fs::symlink("file.txt", root.join("link.txt")).unwrap();

        let err = fs.read("link.txt/".into()).await.unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::NotDirectory), "{err}");
    }

    /// The guard must not cost directories their trailing separator, which is
    /// how a directory is conventionally written, nor block creating one.
    #[tokio::test]
    async fn a_trailing_separator_on_a_directory_still_works() {
        let (root, fs) = jail("trailing-slash-dir");
        std::fs::create_dir_all(root.join("dir")).unwrap();

        assert!(fs.stat("dir/".into()).await.unwrap().is_dir);
        assert!(fs.read_dir("dir/".into()).await.unwrap().is_empty());
        fs.mkdir("made/".into(), false).await.expect("mkdir");
        assert!(fs.stat("made/".into()).await.unwrap().is_dir);
        // A path that does not exist reports that, rather than the new error.
        assert_eq!(
            fs.read("nope/".into()).await.unwrap_err().code(),
            Some(ErrorCode::NotFound),
        );
    }

    #[tokio::test]
    async fn truncate_shortens_and_extends() {
        let (root, fs) = jail("truncate");
        std::fs::write(root.join("f"), b"0123456789").unwrap();
        fs.truncate("f".into(), 4).await.unwrap();
        assert_eq!(std::fs::read(root.join("f")).unwrap(), b"0123");
        // Growing zero-fills rather than leaving the old bytes behind.
        fs.truncate("f".into(), 6).await.unwrap();
        assert_eq!(std::fs::read(root.join("f")).unwrap(), b"0123\0\0");
    }

    /// A temp name must be unpredictable and land inside the jail — the OS temp
    /// directory is outside it, and writing there would be the one filesystem
    /// call that escapes.
    #[tokio::test]
    async fn temp_entries_are_created_inside_the_jail() {
        let (root, fs) = jail("temp");
        let dir = fs.make_temp_dir(String::new(), "d-".into()).await.unwrap();
        let file = fs.make_temp_file(String::new(), "f-".into()).await.unwrap();
        for made in [&dir, &file] {
            let real = crate::path::canonicalize(made).unwrap();
            assert!(
                real.starts_with(crate::path::canonicalize(&root).unwrap()),
                "{made} must be inside the jail"
            );
        }
        assert!(std::path::Path::new(&dir).is_dir());
        assert!(std::path::Path::new(&file).is_file());

        // Two calls must not collide, or "temp" means nothing.
        let again = fs.make_temp_dir(String::new(), "d-".into()).await.unwrap();
        assert_ne!(dir, again);
    }

    /// The prefix becomes part of a name created inside a pinned directory, so
    /// a separator in it would walk out of that directory, past the jail
    /// (review F12, D272). Refused before anything is created, under the whole
    /// jail and under the narrowest write grant alike.
    #[tokio::test]
    async fn a_temp_prefix_cannot_walk_out_of_its_directory() {
        let (root, fs) = jail("temp-prefix");
        std::fs::create_dir_all(root.join("out")).unwrap();
        let scoped =
            SystemFileSystem::with_jail(Arc::new(Jail::new(&root, &root).with_write_allowlist(
                crate::path_allowlist::PathAllowlist::parse(["out"], &root).unwrap(),
            )));
        let outside = std::env::temp_dir();
        let marker = format!("esrun-escape-{}-", std::process::id());
        let prefixes = [
            format!("../{marker}"),
            format!("../../../../../../{}/{marker}", outside.display()),
            format!("{}/{marker}", outside.display()),
            format!("sub/{marker}"),
            format!("..\\{marker}"),
            format!("{marker}\0"),
        ];
        for (fs, dir) in [(&fs, ""), (&fs, "out"), (&scoped, "out")] {
            for prefix in &prefixes {
                for directory in [true, false] {
                    let made = if directory {
                        fs.make_temp_dir(dir.into(), prefix.clone()).await
                    } else {
                        fs.make_temp_file(dir.into(), prefix.clone()).await
                    };
                    let error = made.expect_err(prefix);
                    assert_eq!(
                        error.code(),
                        Some(ErrorCode::InvalidPath),
                        "{prefix:?}: {error}"
                    );
                }
            }
        }
        let escaped: Vec<_> = std::fs::read_dir(&outside)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&marker))
            .collect();
        assert!(escaped.is_empty(), "created outside the jail: {escaped:?}");
        assert_eq!(std::fs::read_dir(root.join("out")).unwrap().count(), 0);
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn real_path_resolves_dot_segments() {
        let (root, fs) = jail("realpath");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/b/f"), b"x").unwrap();
        let real = fs.real_path("a/../a/b/f".into()).await.unwrap();
        assert!(real.ends_with("f"), "{real}");
        assert!(!real.contains(".."), "{real}");
    }

    #[tokio::test]
    async fn real_path_errors_on_a_missing_target() {
        // It answers "where does this really point?", and there is no honest
        // answer for something that is not there.
        let (_root, fs) = jail("realpath-missing");
        assert!(fs.real_path("nope".into()).await.is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn read_link_returns_the_stored_target_and_real_path_follows_it() {
        let (root, fs) = jail("readlink");
        std::fs::write(root.join("target.txt"), b"x").unwrap();
        std::os::unix::fs::symlink("target.txt", root.join("link")).unwrap();

        // Verbatim: the relative target as stored, not a resolved path.
        assert_eq!(fs.read_link("link".into()).await.unwrap(), "target.txt");
        assert!(
            fs.real_path("link".into())
                .await
                .unwrap()
                .ends_with("target.txt")
        );
    }

    /// A link out of the jail must not be followed. `read_link` reads data out
    /// of the link, but `real_path` is an access, and it has to refuse.
    #[cfg(unix)]
    #[tokio::test]
    async fn real_path_refuses_a_link_that_escapes_the_jail() {
        let (root, fs) = jail("readlink-escape");
        let outside = root.parent().unwrap().join("esrun-fs-outside-target");
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("out")).unwrap();
        let err = fs.real_path("out".into()).await.unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::JailEscape), "{err}");
    }

    /// The link's own path is jailed like every other write; the **target** is
    /// the data stored in it, and is not.
    #[cfg(unix)]
    #[tokio::test]
    async fn symlink_writes_a_link_the_jail_reads_back() {
        let (root, fs) = jail("symlink");
        std::fs::write(root.join("target.txt"), b"x").unwrap();
        fs.symlink("target.txt".into(), "link".into(), None)
            .await
            .unwrap();

        assert_eq!(fs.read_link("link".into()).await.unwrap(), "target.txt");
        assert_eq!(fs.read("link".into()).await.unwrap(), b"x");
        // Made where it was asked for, not somewhere resolved.
        assert!(root.join("link").is_symlink());
    }

    /// A link that already exists is not replaced. `ln -sfn` removes first, and
    /// so does a caller who means to: a symlink that silently overwrote would
    /// be the one mutation in this API that destroys without being asked.
    #[cfg(unix)]
    #[tokio::test]
    async fn symlink_refuses_to_replace_what_is_there() {
        let (root, fs) = jail("symlink-exists");
        std::fs::write(root.join("taken"), b"x").unwrap();
        let err = fs
            .symlink("elsewhere".into(), "taken".into(), None)
            .await
            .unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::AlreadyExists), "{err}");
        assert_eq!(std::fs::read(root.join("taken")).unwrap(), b"x");
    }

    /// The link may be *written* pointing anywhere — that is what makes it
    /// usable for the case it exists for, a dependency resolving outside the
    /// project — and it still cannot be *followed* out of the jail.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_may_point_out_of_the_jail_and_still_not_be_followed() {
        let (root, fs) = jail("symlink-outside");
        let outside = root.parent().unwrap().join("esrun-fs-symlink-target");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret"), b"s").unwrap();

        fs.symlink(outside.to_string_lossy().into(), "out".into(), None)
            .await
            .unwrap();
        // Stored verbatim: it is data, and `read_link` hands it back.
        assert_eq!(
            fs.read_link("out".into()).await.unwrap(),
            outside.to_string_lossy()
        );
        // Following it is an access, and the jail is where accesses are judged.
        let err = fs.read("out/secret".into()).await.unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::JailEscape), "{err}");
        let err = fs.real_path("out".into()).await.unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::JailEscape), "{err}");
    }

    /// The link's own path is a write, so a jail escape in *it* is refused
    /// before anything is created.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_cannot_be_created_outside_the_jail() {
        let (root, fs) = jail("symlink-escape");
        let err = fs
            .symlink("x".into(), "../escaped-link".into(), None)
            .await
            .unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::JailEscape), "{err}");
        assert!(!root.parent().unwrap().join("escaped-link").exists());
    }

    /// Following a link that was already there is not the same thing as
    /// following one swapped in afterwards. The first is what every runtime
    /// does — a symlinked config file is written by writing it — and the jail
    /// resolves and confines the target, so it is checked. The second is the
    /// attack, and it is refused.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_write_follows_a_link_that_was_already_there() {
        let (root, fs) = jail("write-through-link");
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::write(root.join("real/config.json"), b"old").unwrap();
        std::os::unix::fs::symlink("real/config.json", root.join("config.json")).unwrap();

        fs.write("config.json".into(), b"new".to_vec(), false)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read(root.join("real/config.json")).unwrap(),
            b"new"
        );
        // Still a link: the write went through it rather than replacing it.
        assert!(root.join("config.json").is_symlink());

        // The same for the other two that resolve their last component.
        fs.truncate("config.json".into(), 1).await.unwrap();
        assert_eq!(std::fs::read(root.join("real/config.json")).unwrap(), b"n");
        fs.chmod("config.json".into(), 0o600).await.unwrap();
    }

    /// `remove` and `rename` are about the **link**, not what it points at.
    /// They resolved the final component before, so removing a link deleted the
    /// file at the other end of it — which is not what any other runtime does,
    /// and is a surprising way to lose a file.
    #[cfg(unix)]
    #[tokio::test]
    async fn removing_a_link_removes_the_link() {
        let (root, fs) = jail("remove-link");
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::write(root.join("real/kept.txt"), b"keep me").unwrap();
        std::os::unix::fs::symlink("real/kept.txt", root.join("link.txt")).unwrap();

        fs.remove("link.txt".into(), false).await.unwrap();
        assert!(!root.join("link.txt").exists());
        assert_eq!(
            std::fs::read(root.join("real/kept.txt")).unwrap(),
            b"keep me",
            "the file the link pointed at must survive"
        );

        std::os::unix::fs::symlink("real/kept.txt", root.join("moved.txt")).unwrap();
        fs.rename("moved.txt".into(), "elsewhere.txt".into())
            .await
            .unwrap();
        assert!(root.join("elsewhere.txt").is_symlink());
        assert!(std::fs::read(root.join("real/kept.txt")).is_ok());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn chmod_sets_the_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (root, fs) = jail("chmod");
        std::fs::write(root.join("k"), b"secret").unwrap();
        fs.chmod("k".into(), 0o600).await.unwrap();
        let mode = std::fs::metadata(root.join("k"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "got {mode:o}");
    }

    /// Resolution must re-canonicalize on every call: a path that resolves
    /// safely while it does not yet exist must be rejected once it becomes a
    /// symlink that escapes the jail. (Guards against caching resolved paths,
    /// which would silently defeat the symlink re-check.)
    #[test]
    fn jailed_rechecks_symlink_escape_on_every_call() {
        let tmp = std::env::temp_dir().join(format!("esrun-fsjail-{}", std::process::id()));
        let root = tmp.join("root");
        let outside = tmp.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let fs = SystemFileSystem::new(&root, &root);

        // "link" does not exist yet -> resolves under the (existing) root.
        let first = fs.jail.jailed("link", Access::Read);
        assert!(first.is_ok(), "should resolve before the symlink exists");

        // Now "link" becomes a symlink pointing outside the jail.
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();

        // A second resolution must re-canonicalize and reject the escape,
        // carrying the stable jail-escape code (SPEC §6 Phase 13).
        let second = fs.jail.jailed("link", Access::Read);
        assert!(
            matches!(
                second,
                Err(ProviderError::Coded {
                    code: ErrorCode::JailEscape,
                    ..
                })
            ),
            "symlink escape must be re-checked with ERR_JAIL_ESCAPE, got {second:?}"
        );

        std::fs::remove_dir_all(&tmp).ok();
    }

    // Provider io failures carry their stable classification (SPEC §6 Phase 13).
    #[tokio::test]
    async fn missing_file_read_carries_the_not_found_code() {
        let tmp = std::env::temp_dir().join(format!("esrun-fscode-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let fs = SystemFileSystem::new(&tmp, &tmp);
        let err = fs.read("does-not-exist.txt".into()).await.unwrap_err();
        assert!(
            matches!(
                err,
                ProviderError::Coded {
                    code: ErrorCode::NotFound,
                    ..
                }
            ),
            "expected ERR_NOT_FOUND, got {err:?}"
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// A refusal names the path as the program wrote it, and nothing the jail
    /// resolved it to: not the root, not a root the command line granted, not
    /// where a link really points (D141). Each case here is one a program can
    /// catch, and each used to carry at least one of those.
    #[tokio::test]
    async fn a_refusal_names_the_path_as_written_and_nothing_it_resolved_to() {
        let base = std::env::temp_dir().join(format!("esrun-fs-spelling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("project");
        let outside = base.join("outside");
        let granted = base.join("granted");
        for dir in [
            root.join("data"),
            root.join("out"),
            outside.clone(),
            granted.clone(),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(outside.join("secret.txt"), b"s").unwrap();
        std::fs::write(root.join("out/file"), b"f").unwrap();
        std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("data/link")).unwrap();
        let root = crate::path::canonicalize(&root).unwrap();
        let fs = SystemFileSystem::with_jail(Arc::new(
            Jail::new(&root, &root)
                .with_read_allowlist(
                    PathAllowlist::parse(["data", granted.to_str().unwrap()], &root).unwrap(),
                )
                .with_write_allowlist(PathAllowlist::parse(["out"], &root).unwrap()),
        ));

        let cases = [
            (
                "../outside/secret.txt",
                fs.read("../outside/secret.txt".into()).await,
            ),
            ("data/link", fs.read("data/link".into()).await),
            ("package.json", fs.read("package.json".into()).await),
            ("data/missing.txt", fs.read("data/missing.txt".into()).await),
        ];
        for (written, result) in cases {
            let err = result.expect_err(written);
            let message = err.to_string();
            assert!(message.contains(written), "{written}: {message}");
            for host in [&root, &outside, &granted] {
                assert!(
                    !message.contains(host.to_str().unwrap()),
                    "{written} leaked {}: {message}",
                    host.display()
                );
            }
        }
        // The same for mutations: the root guard, and a level of a recursive
        // `mkdir` that fails partway, which resolves paths of its own making.
        for (written, err) in [
            (
                "out/..",
                fs.remove("out/..".into(), true).await.unwrap_err(),
            ),
            (
                "out/file/sub",
                fs.mkdir("out/file/sub".into(), true).await.unwrap_err(),
            ),
        ] {
            let message = err.to_string();
            assert!(message.contains(written), "{written}: {message}");
            assert!(
                !message.contains(root.to_str().unwrap()),
                "{written}: {message}"
            );
        }
        std::fs::remove_dir_all(&base).ok();
    }

    /// An escape tells a run with a grant outside the jail that the grant did
    /// not cover it either — without naming the grant.
    #[tokio::test]
    async fn an_escape_mentions_a_grant_without_naming_it() {
        let (root, _) = jail("escape-grant");
        let granted = std::env::temp_dir().join(format!("esrun-fs-granted-{}", std::process::id()));
        std::fs::create_dir_all(&granted).unwrap();
        let fs =
            SystemFileSystem::with_jail(Arc::new(Jail::new(&root, &root).with_read_allowlist(
                PathAllowlist::parse([".", granted.to_str().unwrap()], &root).unwrap(),
            )));
        let err = fs.read("/elsewhere/x".into()).await.unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::JailEscape), "{err}");
        let message = err.to_string();
        assert!(message.contains("granted on the command line"), "{message}");
        assert!(!message.contains(granted.to_str().unwrap()), "{message}");
        std::fs::remove_dir_all(&granted).ok();
    }

    // ---- check-then-use: a directory swapped after the call ------------------
    //
    // The attack every one of these replays: a guest issues an operation on
    // `d/…`, then — before it runs — renames `d` away and puts a symlink to a
    // directory outside the jail in its place. Issued in one tick from
    // JavaScript, the swap lands before any deferred work does, so this is not
    // a race to win; it is the order things happen in.

    /// A jail with `d/secret.txt` inside and a directory outside it holding a
    /// file of the same name, plus a function performing the swap.
    fn swap_scene(name: &str) -> (PathBuf, PathBuf, SystemFileSystem) {
        let (root, fs) = jail(name);
        let outside = root.with_file_name(format!(
            "{}-outside",
            root.file_name().unwrap().to_string_lossy()
        ));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(root.join("d")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("d/secret.txt"), b"inside").unwrap();
        std::fs::write(outside.join("secret.txt"), b"OUTSIDE").unwrap();
        (root, outside, fs)
    }

    fn plain_scan() -> GlobScanOptions {
        GlobScanOptions {
            dot: false,
            absolute: false,
            only_files: false,
            follow_symlinks: false,
        }
    }

    fn swap(root: &Path, outside: &Path) {
        std::fs::rename(root.join("d"), root.join("d_old")).unwrap();
        std::os::unix::fs::symlink(outside, root.join("d")).unwrap();
    }

    #[tokio::test]
    async fn a_copy_reads_the_directory_it_checked_not_the_one_swapped_in() {
        let (root, outside, fs) = swap_scene("swap-copy-read");
        let copying = fs.copy("d/secret.txt".into(), "loot.txt".into());
        swap(&root, &outside);
        copying.await.unwrap();
        assert_eq!(std::fs::read(root.join("loot.txt")).unwrap(), b"inside");
        std::fs::remove_dir_all(&outside).ok();
    }

    #[tokio::test]
    async fn a_copy_writes_into_the_directory_it_checked_not_the_one_swapped_in() {
        let (root, outside, fs) = swap_scene("swap-copy-write");
        std::fs::write(root.join("in.txt"), b"planted").unwrap();
        let copying = fs.copy("in.txt".into(), "d/planted.txt".into());
        swap(&root, &outside);
        copying.await.unwrap();
        assert!(
            !outside.join("planted.txt").exists(),
            "the copy followed the swapped name out of the jail"
        );
        assert_eq!(
            std::fs::read(root.join("d_old/planted.txt")).unwrap(),
            b"planted"
        );
        std::fs::remove_dir_all(&outside).ok();
    }

    #[tokio::test]
    async fn a_copy_keeps_the_source_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (root, fs) = jail("copy-mode");
        std::fs::write(root.join("run.sh"), b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(root.join("run.sh"), std::fs::Permissions::from_mode(0o751))
            .unwrap();
        fs.copy("run.sh".into(), "copy.sh".into()).await.unwrap();
        let mode = std::fs::metadata(root.join("copy.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o751);
    }

    #[tokio::test]
    async fn copying_a_directory_is_refused_and_creates_nothing() {
        let (root, fs) = jail("copy-dir");
        std::fs::create_dir_all(root.join("dir")).unwrap();
        fs.copy("dir".into(), "out".into()).await.unwrap_err();
        assert!(!root.join("out").exists());
    }

    #[test]
    fn a_pinned_stat_and_listing_describe_the_directory_that_was_checked() {
        let (root, outside, fs) = swap_scene("swap-stat");
        let file = fs.jail.anchored("d/secret.txt", Access::Read).unwrap();
        let dir = fs.jail.anchored("d", Access::Read).unwrap();
        // `d` as a link is a different thing from `d/` the directory: pin the
        // listing to the directory itself, from its parent, as `readDir` does.
        swap(&root, &outside);
        assert_eq!(file.stat().unwrap().size, b"inside".len() as u64);
        // The listing of `d` names the link now at `d`, which is refused —
        // never followed to the outside directory's entries.
        let Err(err) = dir.list() else {
            panic!("a listing through the swapped link")
        };
        assert_eq!(err.code(), Some(ErrorCode::NotFound), "{err}");
        std::fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn a_link_at_the_name_is_not_followed_by_stat() {
        let (root, outside, fs) = swap_scene("swap-stat-final");
        let anchored = fs.jail.anchored("d/secret.txt", Access::Read).unwrap();
        std::fs::remove_file(root.join("d/secret.txt")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("d/secret.txt")).unwrap();
        let Err(err) = anchored.stat() else {
            panic!("a stat through the link")
        };
        assert_eq!(err.code(), Some(ErrorCode::NotFound), "{err}");
        std::fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn a_temp_entry_lands_in_the_directory_that_was_checked() {
        let (root, outside, fs) = swap_scene("swap-temp");
        let base = fs.jail.temp_base("d", Access::Write).unwrap();
        // The swap replaces `d` itself: what is pinned is `d`'s parent, so the
        // listing open sees the link and refuses it.
        swap(&root, &outside);
        base.make_temp("t-", false).unwrap_err();
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
        std::fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn temp_entries_are_owner_only_and_exclusive() {
        use std::os::unix::fs::PermissionsExt;
        let (root, fs) = jail("temp-mode");
        let base = fs.jail.temp_base("", Access::Write).unwrap();
        let file = base.make_temp("f-", false).unwrap();
        let dir = base.make_temp("d-", true).unwrap();
        assert!(file.starts_with(crate::path::canonicalize(&root).unwrap()));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(&dir), 0o700);
    }

    #[tokio::test]
    async fn a_glob_scan_lists_the_tree_it_checked_not_the_one_swapped_in() {
        let (root, outside, fs) = swap_scene("swap-glob");
        std::fs::create_dir_all(root.join("d/sub")).unwrap();
        std::fs::write(outside.join("only-outside.txt"), b"x").unwrap();
        let scanning = fs.glob_scan("d".into(), "**/*".into(), plain_scan());
        swap(&root, &outside);
        let mut names = scanning.await.unwrap_or_default();
        names.sort();
        assert!(
            !names.iter().any(|n| n.contains("only-outside")),
            "the scan listed a directory outside the jail: {names:?}"
        );
        std::fs::remove_dir_all(&outside).ok();
    }

    #[tokio::test]
    async fn a_glob_scan_does_not_descend_through_a_link_by_default() {
        let (root, outside, fs) = swap_scene("glob-link");
        std::fs::write(root.join("d/a.txt"), b"x").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("d/out")).unwrap();
        let mut names = fs
            .glob_scan("d".into(), "**/*".into(), plain_scan())
            .await
            .unwrap();
        names.sort();
        assert_eq!(names, ["a.txt", "out", "secret.txt"]);
        // A base that is a file has nothing below it.
        let none = fs
            .glob_scan("d/a.txt".into(), "**/*".into(), plain_scan())
            .await
            .unwrap();
        assert!(none.is_empty());
        std::fs::remove_dir_all(&outside).ok();
    }
}
