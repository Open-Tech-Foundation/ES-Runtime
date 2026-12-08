//! The root jail (DECISIONS D25, D180): resolving a path the program wrote to
//! the real location it may reach, and pinning that answer so the syscall acts
//! where the check looked.
//!
//! Every door onto the filesystem — the async [`SystemFileSystem`]
//! (`runtime:fs`), the synchronous [`SystemSyncFileSystem`] (`runtime:wasi`,
//! archive sources), the embedded database's VFS — holds an `Arc<Jail>` and asks
//! it. None of them carries a copy of the policy, so none of them can drift
//! from it, and a new door starts with the whole of it rather than the parts
//! somebody remembered to copy.
//!
//! [`anchor`] is a private submodule: the only way to get an [`Anchored`] is
//! through a `Jail` method, so nothing can pin a path the jail did not admit.
//!
//! [`SystemFileSystem`]: crate::SystemFileSystem
//! [`SystemSyncFileSystem`]: crate::SystemSyncFileSystem

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use es_runtime_common::ErrorCode;
use es_runtime_providers::ProviderError;

use crate::path;
use crate::path_allowlist::{Access, PathAllowlist};
use crate::refusal::Refusal;

mod anchor;
mod name;
mod tree;

pub(crate) use anchor::{Anchored, OpenMode};
pub(crate) use tree::PinnedTree;

/// The one answer to "may this path be reached, and where is it?" for every
/// door onto the filesystem (DECISIONS D180): `runtime:fs`, `runtime:wasi`, the
/// embedded database's files and archive extraction all resolve through one
/// `Jail`, built once per run. Relative paths resolve against `base`; every
/// access is confined to the canonicalized `root`, any subtree the command line
/// added (D54), and the scope lists (D38).
pub struct Jail {
    base: PathBuf,
    /// Whether `base` canonicalized when the jail was built. A path joined onto
    /// a base that did not may hold a link above anything the walk sees, so
    /// only a canonical base lets [`plain`](Self::plain) skip resolution.
    #[cfg_attr(
        not(unix),
        expect(dead_code, reason = "read only by the Unix plain-path fast path")
    )]
    base_canonical: bool,
    root: PathBuf,
    /// Paths reads may touch (`--allow-read=<paths>`). `None` ⇒ anywhere inside
    /// the root jail.
    allow_read: Option<Arc<PathAllowlist>>,
    /// Paths writes may touch (`--allow-write=<paths>`). `None` ⇒ anywhere
    /// inside the root jail.
    allow_write: Option<Arc<PathAllowlist>>,
    /// The roots a **read** may resolve under: the jail, then any path the
    /// allowlist named outside it (D54). Precomputed rather than derived per
    /// call — it changes only when the policy is built.
    read_roots: Vec<PathBuf>,
    /// The same for writes. Separate, because `--allow-read=/etc/certs` must
    /// not make `/etc/certs` writable: the two flags are two grants.
    write_roots: Vec<PathBuf>,
    /// The root held open, for a jail [`beneath`](Self::beneath) another
    /// (D272). `None` for the jail built from configuration, whose root is
    /// opened by path: the operator named it, and nothing the guest does
    /// moves it.
    pin: Option<Arc<anchor::Pin>>,
}

impl Jail {
    /// Builds a jail: relative paths resolve under `base`, and every access is
    /// confined to the canonicalized `root`.
    pub fn new(base: impl AsRef<Path>, root: impl AsRef<Path>) -> Self {
        let root =
            path::canonicalize(root.as_ref()).unwrap_or_else(|_| root.as_ref().to_path_buf());
        // Spelled the way the root is, so `spelled` can find one in the other
        // where the two differ only by a link (`/tmp` on macOS). Resolution
        // canonicalizes every path it joins onto the base anyway.
        let (base, base_canonical) = match path::canonicalize(base.as_ref()) {
            Ok(base) => (base, true),
            Err(_) => (base.as_ref().to_path_buf(), false),
        };
        Jail {
            base,
            base_canonical,
            read_roots: vec![root.clone()],
            write_roots: vec![root.clone()],
            root,
            allow_read: None,
            allow_write: None,
            pin: None,
        }
    }

    /// Scopes reads to `allow` — `esrun --allow-read=<paths>` (D38).
    ///
    /// Inside the jail the list **narrows**: only the named subtrees are
    /// readable. An entry *outside* the jail **adds** that subtree (D54), which
    /// is how a server reaches a TLS certificate in `/etc/letsencrypt` — a
    /// location no project root contains and no renewal writes inside one. Only
    /// a path typed on the command line can do that; guest code cannot move the
    /// boundary, which is what the jail is for.
    #[must_use]
    pub fn with_read_allowlist(mut self, allow: PathAllowlist) -> Self {
        self.read_roots = roots_with(&self.root, &allow);
        self.allow_read = Some(Arc::new(allow));
        self
    }

    /// Scopes writes to `allow` — `esrun --allow-write=<paths>` (D38). Same
    /// reading as [`with_read_allowlist`](Self::with_read_allowlist), against
    /// its own grant: reading a path never implies writing it.
    #[must_use]
    pub fn with_write_allowlist(mut self, allow: PathAllowlist) -> Self {
        self.write_roots = roots_with(&self.root, &allow);
        self.allow_write = Some(Arc::new(allow));
        self
    }

    /// The working directory the program was started in — the jail's root —
    /// as a path relative to the base (the entry's directory): `.` when they
    /// are the same, `..` for a bundle at `dist/server.js`.
    ///
    /// Lexical: it counts the base's components below the root, both of which
    /// the program already knows the relation of (it can walk `..` itself), so
    /// it says nothing about the host. `None` when the base is not under the
    /// root.
    pub fn root_from_base(&self) -> Option<String> {
        let below = self.base.strip_prefix(&self.root).ok()?;
        let depth = below.components().count();
        Some(if depth == 0 {
            ".".to_string()
        } else {
            vec![".."; depth].join("/")
        })
    }

    /// The path as an error names it: what the program wrote, and — when that
    /// was relative to a base below the root — where it lands in the project.
    ///
    /// A bundle at `dist/server.js` that reads `public/index.html` reaches
    /// `dist/public/index.html`, and a refusal naming only `public/index.html`
    /// reads as though `--allow-read=public` had failed to cover it. The second
    /// spelling is the one a grant has to name, because grants and the root are
    /// both the working directory (D79).
    ///
    /// Lexical, not resolved: the base and the program's own spelling are all
    /// it is made of, both of which the program already knows, so it says
    /// nothing about where a link leads (D141). A path whose join leaves the
    /// root is shown as written, as D141 shows every escape.
    pub(crate) fn spelled(&self, p: &str) -> String {
        let raw = Path::new(p);
        if raw.is_absolute() || self.base == self.root {
            return p.to_string();
        }
        let mut joined = self.base.clone();
        for part in raw.components() {
            match part {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    joined.pop();
                }
                other => joined.push(other),
            }
        }
        match joined.strip_prefix(&self.root) {
            Ok(rel) if !rel.as_os_str().is_empty() && rel != raw => {
                format!("{p} ({} in the project)", path::to_slash(rel))
            }
            _ => p.to_string(),
        }
    }

    /// The roots an access of this kind may resolve under.
    pub(crate) fn roots(&self, access: Access) -> &[PathBuf] {
        match access {
            Access::Read => &self.read_roots,
            Access::Write => &self.write_roots,
        }
    }

    /// The read scope list, if one was set — for a walk that has to re-check
    /// each entry it finds.
    pub(crate) fn allow_read(&self) -> Option<Arc<PathAllowlist>> {
        self.allow_read.clone()
    }

    /// The list for `access`, if one was set.
    pub(crate) fn allowlist(&self, access: Access) -> Option<&PathAllowlist> {
        match access {
            Access::Read => self.allow_read.as_deref(),
            Access::Write => self.allow_write.as_deref(),
        }
    }

    /// Applies the scope list to an **already-resolved** path.
    ///
    /// After canonicalization and never before: a symlink is a name for a file
    /// elsewhere, so judging the name the guest wrote would let
    /// `--allow-read=./data` admit `./data/link-to-etc/passwd` — the hole the
    /// root jail exists to close, reopened one level in.
    pub(crate) fn scoped(&self, real: PathBuf, access: Access) -> Result<PathBuf, Refusal> {
        match self.allowlist(access) {
            Some(allow) => allow.check(&real, access).map(|()| real),
            None => Ok(real),
        }
    }

    /// The jailed directory a temp entry goes in: `dir`, or the base directory
    /// when empty. Deliberately *not* the OS temp directory — that lives outside
    /// the root jail, so writing there would be the one filesystem call that
    /// escapes it.
    ///
    /// Pinned, like every other directory a write lands in: the entry is
    /// created relative to this descriptor, so a `dir` swapped for a link
    /// between the check and the create cannot move it.
    pub(crate) fn temp_base(&self, dir: &str, access: Access) -> Result<Anchored, ProviderError> {
        let (real, shown) = if dir.is_empty() {
            let real = confine(&self.base, self.roots(access))
                .and_then(|real| self.scoped(real, access))
                .map_err(|refused| refused.named("."))?;
            (real, ".".to_string())
        } else {
            (self.jailed(dir, access)?, self.spelled(dir))
        };
        self.walk(&real, access, &shown)
    }

    /// Pins `real` — already admitted for `access` — by the descriptor walk,
    /// starting from this jail's pinned root when it has one.
    fn walk(&self, real: &Path, access: Access, shown: &str) -> Result<Anchored, ProviderError> {
        anchor::anchor(real, self.roots(access), self.pin.as_deref(), shown)
    }

    /// Metadata of this jail's root: from the pinned descriptor when there is
    /// one, so it describes the directory the jail acts in even after the
    /// path to it changed.
    pub(crate) fn stat_root(&self) -> Result<es_runtime_providers::FileStat, ProviderError> {
        #[cfg(unix)]
        if let Some(pin) = &self.pin {
            return anchor::stat_fd(&pin.fd, ".");
        }
        std::fs::metadata(&self.root)
            .map(|meta| crate::system_fs::file_stat(&meta))
            .map_err(|e| ProviderError::from_io(".", &e))
    }

    /// A jail whose root is the directory `p`, inside this one (D272).
    ///
    /// A WASI preopen is a boundary of its own — a guest given `/a` and `/b`
    /// must not reach one from the other — and a boundary is a jail, not a
    /// string prefix checked somewhere else. The directory must be one this
    /// jail's roots hold for reading or writing; the new jail admits an access
    /// only if this one's roots held the directory for it, and carries this
    /// jail's scope lists, so a path beneath it passes every check this jail would
    /// make *and* stays beneath `p`. Links resolve as under any root: followed
    /// while they stay beneath, refused as an escape when they leave.
    ///
    /// The root is opened now and held (on Unix): later walks start from that
    /// descriptor, so renaming `p` away or replacing it with a link does not
    /// move the jail. Windows resolves by path, the window D180 names.
    pub(crate) fn beneath(&self, p: &str) -> Result<Jail, ProviderError> {
        let raw = reject_empty(p)?;
        let abs = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            self.base.join(raw)
        };
        let shown = self.spelled(p);
        // Admitted by the roots, not by the scope lists: the lists judge each
        // path beneath, as they do in this jail. A preopen of `.` under
        // `--allow-read=data` reads `data` and nothing else, as `runtime:fs`
        // does with the same grant.
        let readable = confine(&abs, self.roots(Access::Read)).ok();
        let writable = confine(&abs, self.roots(Access::Write)).ok();
        let (real, access) = match (&readable, &writable) {
            (Some(real), _) => (real.clone(), Access::Read),
            (None, Some(real)) => (real.clone(), Access::Write),
            (None, None) => {
                // Named as a read would have been refused, which is the error
                // the program would get from reading the directory itself.
                return Err(self
                    .jailed_as(p, p, Access::Read)
                    .err()
                    .unwrap_or_else(|| Refusal::Escape { granted: false }.named(&shown)));
            }
        };
        let anchored = self.walk(&real, access, &shown)?;
        #[cfg(unix)]
        let pin = anchor::Pin {
            path: real.clone(),
            fd: anchored.open_dir()?,
        };
        #[cfg(not(unix))]
        let pin = {
            if !anchored.is_dir()? {
                return Err(ProviderError::Coded {
                    code: ErrorCode::NotDirectory,
                    message: format!("{shown} is not a directory"),
                });
            }
            anchor::Pin { path: real.clone() }
        };
        let only = |admitted: bool| {
            if admitted {
                vec![real.clone()]
            } else {
                Vec::new()
            }
        };
        Ok(Jail {
            base: real.clone(),
            base_canonical: true,
            read_roots: only(readable.is_some()),
            write_roots: only(writable.is_some()),
            root: real,
            allow_read: self.allow_read.clone(),
            allow_write: self.allow_write.clone(),
            pin: Some(Arc::new(pin)),
        })
    }

    /// The three refusals every resolution passes, in order — the jail, the
    /// root-mutation guard, the scope list — on an absolute path.
    ///
    /// Nothing here names a path: a [`Refusal`] is turned into an error by the
    /// caller, which is the one that knows what the program wrote (D141).
    pub(crate) fn admit(&self, abs: &Path, access: Access) -> Result<PathBuf, Refusal> {
        let resolved = confine(abs, self.roots(access))?;
        self.scoped(
            reject_root_mutation(resolved, self.roots(access), access)?,
            access,
        )
    }

    /// Like [`jailed`](Self::jailed) but without resolving the **final**
    /// component: the parent chain is canonicalized and confined, then the last
    /// name is reattached literally.
    ///
    /// `read_link` needs this. Resolving the whole path follows the very link it
    /// is being asked about, so it would read the target's target — or, for a
    /// link to a regular file, fail with `EINVAL`. The parent is still fully
    /// resolved and jailed, so the link being read is provably inside the root.
    ///
    /// A refusal names `shown` rather than `p`: they differ only for a path
    /// this provider built from the one the program wrote, such as one level
    /// of a recursive `mkdir` (D141).
    pub(crate) fn jailed_nofollow_as(
        &self,
        p: &str,
        shown: &str,
        access: Access,
    ) -> Result<PathBuf, ProviderError> {
        let raw = reject_empty(p)?;
        let abs = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            self.base.join(raw)
        };
        // A path that names a **root itself** — `.`, `./`, `data/..`, or the
        // root's own absolute path — has no parent this may resolve: the
        // directory above the jail is not somewhere it is allowed to look, and
        // holding back the last component would send it there. Resolved whole
        // instead, which is also where the root-mutation guard lives.
        //
        // It only began to matter when mutations moved onto this path. `remove`
        // and `chmod` must not resolve their final component (removing a link
        // removes the link), and `remove(".")` then arrived here for the first
        // time — and was reported as an escape from `/tmp` rather than as the
        // refusal to destroy the sandbox that it is.
        if let Ok(real) = path::canonicalize(&abs)
            && self.roots(access).contains(&real)
        {
            return reject_root_mutation(real, self.roots(access), access)
                .and_then(|real| self.scoped(real, access))
                .map_err(|refused| refused.named(&self.spelled(shown)));
        }
        let (parent, name) = match (abs.parent(), abs.file_name()) {
            (Some(parent), Some(name)) => (parent.to_path_buf(), name.to_os_string()),
            // No final component to hold back (a bare root); fall through.
            _ => {
                return self
                    .admit(&abs, access)
                    .map_err(|refused| refused.named(&self.spelled(shown)));
            }
        };
        let resolved = confine(&parent, self.roots(access))
            .map(|parent| parent.join(name))
            .and_then(|resolved| reject_root_mutation(resolved, self.roots(access), access))
            .and_then(|resolved| self.scoped(resolved, access))
            .map_err(|refused| refused.named(&self.spelled(shown)))?;
        reject_trailing_slash_on_a_file(p, &resolved)?;
        Ok(resolved)
    }

    /// A jailed path, **pinned to the directory it resolved in**, following a
    /// symlink at the final component as `jailed` does.
    ///
    /// The pair every mutation uses now. [`jailed`](Self::jailed) decides
    /// whether the path is allowed; [`anchor`](crate::anchor) makes the answer
    /// stick, by holding the parent open so the syscall cannot be pointed at a
    /// different directory than the one that was checked.
    pub(crate) fn anchored(&self, p: &str, access: Access) -> Result<Anchored, ProviderError> {
        self.anchored_as(p, p, access)
    }

    /// [`anchored`](Self::anchored), naming `shown`.
    pub(crate) fn anchored_as(
        &self,
        p: &str,
        shown: &str,
        access: Access,
    ) -> Result<Anchored, ProviderError> {
        if let Some(anchored) = self.plain(p, shown, access, true) {
            return Ok(anchored);
        }
        let real = self.jailed_as(p, shown, access)?;
        self.walk(&real, access, &self.spelled(shown))
    }

    /// A plain path, pinned without being canonicalized (DECISIONS D229) — or
    /// `None`, and the caller resolves it the full way.
    ///
    /// Plain means: not empty, no trailing separator, nothing but normal names
    /// below a root of this access kind — `.` normalizes away, `..` does not —
    /// joined onto a canonical base. The
    /// root-mutation guard and the scope list are applied to it as written,
    /// then [`anchor_plain`](anchor::anchor_plain) walks it and proves no
    /// component is a link — which makes the path as written its canonical
    /// form, and those checks the ones [`confine`] would have made.
    ///
    /// Only an unremarkable success is decided here. A link, a `..`, a refusal
    /// or any error falls through to the canonicalizing path, so every refusal
    /// and every message stays its own.
    #[cfg(unix)]
    fn plain(&self, p: &str, shown: &str, access: Access, follow_final: bool) -> Option<Anchored> {
        use std::path::Component;
        if p.is_empty() || has_trailing_separator(p) || !self.base_canonical {
            return None;
        }
        let raw = Path::new(p);
        let abs = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            self.base.join(raw)
        };
        if !abs
            .components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
        {
            return None;
        }
        let roots = self.roots(access);
        let root = roots
            .iter()
            .find(|root| abs.starts_with(root) && abs != **root)?;
        let abs = reject_root_mutation(abs, roots, access).ok()?;
        let abs = self.scoped(abs, access).ok()?;
        anchor::anchor_plain(
            &abs,
            root,
            self.pin.as_deref(),
            &self.spelled(shown),
            follow_final,
        )
    }

    /// Windows has no `*at` family to walk with; every path resolves in full.
    #[cfg(not(unix))]
    fn plain(&self, _: &str, _: &str, _: Access, _: bool) -> Option<Anchored> {
        None
    }

    /// The same, without resolving the final component — for an operation
    /// about the link rather than about what it points at.
    pub(crate) fn anchored_nofollow(
        &self,
        p: &str,
        access: Access,
    ) -> Result<Anchored, ProviderError> {
        self.anchored_nofollow_as(p, p, access)
    }

    /// [`anchored_nofollow`](Self::anchored_nofollow), naming `shown`.
    pub(crate) fn anchored_nofollow_as(
        &self,
        p: &str,
        shown: &str,
        access: Access,
    ) -> Result<Anchored, ProviderError> {
        // The final name is acted on as itself, so it may be a link: only the
        // parents need proving plain.
        if let Some(anchored) = self.plain(p, shown, access, false) {
            return Ok(anchored);
        }
        let real = self.jailed_nofollow_as(p, shown, access)?;
        self.walk(&real, access, &self.spelled(shown))
    }

    /// Pins the directory `p` for writing beneath it (D180). Admitted like any
    /// write — the jail, then the scope list — except that a root itself may be
    /// pinned: the root-mutation guard is about removing or renaming a root,
    /// and a tree cannot do either to the directory it is pinned to.
    pub(crate) fn open_tree(&self, p: &str, access: Access) -> Result<PinnedTree, ProviderError> {
        let raw = reject_empty(p)?;
        let abs = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            self.base.join(raw)
        };
        // The directory's own name is not followed: a link there would pin
        // wherever it points, and a tree is written without following links.
        // Its parents are resolved as every jailed path is. A root is taken
        // whole, since it has no parent the jail may look in.
        let real = match path::canonicalize(&abs) {
            Ok(real) if self.roots(access).contains(&real) => Ok(real),
            _ => match (abs.parent(), abs.file_name()) {
                (Some(parent), Some(name)) => {
                    confine(parent, self.roots(access)).map(|parent| parent.join(name))
                }
                _ => confine(&abs, self.roots(access)),
            },
        }
        .and_then(|real| self.scoped(real, access))
        .map_err(|refused| refused.named(&self.spelled(p)))?;
        let anchored = self.walk(&real, access, &self.spelled(p))?;
        PinnedTree::pin(&anchored)
    }

    /// Opens `p` through the jail and returns a handle **pinned to what the
    /// check agreed on**.
    ///
    /// `runtime:db`'s VFS needs a raw handle it can hand the engine, not the
    /// provider's own read/write. Resolving and then giving the engine the
    /// *path* would reopen the check-then-use race this crate closes everywhere
    /// else — a directory swapped for a symlink after the check — so the open
    /// happens here, by descriptor, and the caller gets the handle that was
    /// approved.
    #[cfg(unix)]
    pub(crate) fn open_anchored(
        &self,
        p: &str,
        access: Access,
        mode: OpenMode,
    ) -> Result<std::fs::File, ProviderError> {
        self.anchored(p, access)?.open_mode(mode)
    }

    /// Removes `p` through the jail, acting on the link at it rather than what
    /// it points at, with the parent pinned — the same rule
    /// [`remove_file`](crate::SystemFileSystem::remove_file) follows.
    #[cfg(unix)]
    pub(crate) fn remove_anchored(
        &self,
        p: &str,
        access: Access,
        directory: bool,
    ) -> Result<(), ProviderError> {
        self.anchored_nofollow(p, access)?.unlink(directory)
    }

    /// Resolves `p` (relative to `base`) and confines it to `root`, returning the
    /// real, jailed path. Existing paths are canonicalized; for a not-yet-created
    /// path, the deepest existing ancestor is canonicalized and checked, then the
    /// remaining (literal, `..`-free) components are reattached.
    ///
    /// This re-canonicalizes on every call by design: the jail's safety against
    /// symlink swaps depends on it, so the result must never be cached across
    /// calls (the filesystem is mutable, and a path validated once can later
    /// become a symlink escape).
    pub(crate) fn jailed(&self, p: &str, access: Access) -> Result<PathBuf, ProviderError> {
        self.jailed_as(p, p, access)
    }

    /// [`jailed`](Self::jailed), naming `shown` in any refusal instead of `p`.
    pub(crate) fn jailed_as(
        &self,
        p: &str,
        shown: &str,
        access: Access,
    ) -> Result<PathBuf, ProviderError> {
        let raw = reject_empty(p)?;
        let abs = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            self.base.join(raw)
        };
        // The trailing-separator check stats the target, so it runs after the
        // scope list: whether an unlisted path is a directory is not something
        // a refusal should answer.
        let resolved = self
            .admit(&abs, access)
            .map_err(|refused| refused.named(&self.spelled(shown)))?;
        reject_trailing_slash_on_a_file(p, &resolved)?;
        Ok(resolved)
    }
}

/// The jail plus whatever `allow` named outside it — the roots one access kind
/// may resolve under, jail first so it is the one an error names.
fn roots_with(root: &Path, allow: &PathAllowlist) -> Vec<PathBuf> {
    let mut roots = vec![root.to_path_buf()];
    roots.extend(allow.roots_outside(root));
    roots
}

/// Rejects the empty path before it can be joined onto the base directory.
///
/// `Path::new("").is_absolute()` is false and `base.join("")` is `base`, so an
/// empty argument silently *becomes the root jail* — which is how
/// `remove("", { recursive: true })` came to delete the whole project. There is
/// no operation for which an empty path is the intended target, and Node's
/// `fs` rejects it too (`ENOENT` on `""`), so it fails here rather than
/// resolving to something the caller never named.
pub(crate) fn reject_empty(p: &str) -> Result<&Path, ProviderError> {
    if p.is_empty() {
        return Err(ProviderError::Coded {
            code: ErrorCode::InvalidPath,
            message: "path is empty (an empty path names no file; it is not the current directory)"
                .into(),
        });
    }
    Ok(Path::new(p))
}

/// Refuses a **mutation** whose resolved target is the root jail itself.
///
/// The empty-path guard above closes the sharpest spelling, but not the others:
/// `.`, `./`, `data/..` and the root's own absolute path all legitimately
/// resolve to the root, and reads of them (`stat(".")`, `readDir(".")`) are
/// ordinary and must keep working. What must not happen is a *write* landing
/// there — removing, renaming, truncating or chmod'ing the root is never a
/// coherent request from inside the jail, and every one of them destroys the
/// sandbox the guest is running in.
///
/// Writes *below* the root are unaffected, and so is creating an entry directly
/// in it: this compares the resolved target, and a new child resolves to
/// `root/<name>`, not to `root`.
pub(crate) fn reject_root_mutation(
    resolved: PathBuf,
    roots: &[PathBuf],
    access: Access,
) -> Result<PathBuf, Refusal> {
    // Every root, not just the jail: a directory the command line granted is a
    // boundary of this run in exactly the same way, and removing it out from
    // under the grant is the same self-destruction one level along.
    //
    // A *directory*, though. A file the command line granted (D243) is the
    // thing the grant is for: writing it is the point, and removing or
    // renaming it destroys no sandbox, just as for any file inside one. The
    // stat runs only when the target is a root at all, which is rare.
    if access == Access::Write
        && roots.contains(&resolved)
        && std::fs::metadata(&resolved).is_ok_and(|m| m.is_dir())
    {
        return Err(Refusal::Root);
    }
    Ok(resolved)
}

/// Outside every root. Says whether the command line added any — a run with
/// `--allow-read=/etc/certs` that still cannot reach a path should see that the
/// grant did not cover it — without naming them (D141).
fn escape(roots: &[PathBuf]) -> Refusal {
    Refusal::Escape {
        granted: roots.len() > 1,
    }
}

/// Reads a whole file confined to `roots`, through the descriptor walk
/// (DECISIONS D272).
///
/// For a door that reads under roots of its own rather than under the jail's
/// grants: module loading reads beneath the project root and the packages it
/// links (D234), and is governed by the import policy, not by `--allow-read`
/// (D21/D40). Resolution decided which file; this reads *that* file. The path
/// is confined again, the directory it resolved in is pinned by descriptor,
/// and the final name is opened without following a link — so a directory
/// replaced with a link after resolution, or during this call, is refused
/// rather than read through. `shown` is what an error names (D141).
pub(crate) fn read_confined(
    p: &Path,
    roots: &[PathBuf],
    shown: &str,
) -> Result<Vec<u8>, ProviderError> {
    use std::io::Read;
    let real = confine(p, roots).map_err(|refused| refused.named(shown))?;
    let anchored = anchor::anchor(&real, roots, None, shown)?;
    let mut bytes = Vec::new();
    anchored
        .open()?
        .read_to_end(&mut bytes)
        .map_err(|e| anchor::failed(shown, e))?;
    Ok(bytes)
}

pub(crate) fn confine(abs: &Path, roots: &[PathBuf]) -> Result<PathBuf, Refusal> {
    let mut existing = abs.to_path_buf();
    let mut tail: Vec<OsString> = Vec::new();
    loop {
        if let Ok(real) = path::canonicalize(&existing) {
            let mut out = real;
            for seg in tail.iter().rev() {
                out.push(seg);
            }
            // Judged whole: the canonical part that exists plus the literal
            // tail that does not, whose names cannot be links (they are not
            // there) or `..` (refused below). Judging only the existing part
            // refused a file the command line granted before it was created —
            // `--allow-write=/var/log/app.log`, whose existing part is
            // `/var/log`, outside the one-file root (D243).
            //
            // Any of the roots: `roots[0]` is the project jail and the rest are
            // what the command line added (D54). One `within_root` per root
            // rather than a cleverer structure — the list is the jail plus a
            // handful of explicitly typed paths, never more.
            if !roots.iter().any(|root| path::within_root(&out, root)) {
                return Err(escape(roots));
            }
            return Ok(out);
        }
        // Not present yet — climb to the parent, remembering the literal tail.
        // A `..`/empty tail component has no `file_name`, so it is rejected here
        // (no climbing out of the jail through a non-existent `..`).
        match existing.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                existing = existing
                    .parent()
                    .map(Path::to_path_buf)
                    .ok_or_else(|| escape(roots))?;
            }
            None => return Err(escape(roots)),
        }
    }
}

/// Whether the path the guest wrote ends in a separator, which POSIX reads as
/// "this name must be a directory".
fn has_trailing_separator(p: &str) -> bool {
    // Windows accepts either separator; Unix treats a backslash as an ordinary
    // filename character, so only `/` counts there.
    p.ends_with('/') || (cfg!(windows) && p.ends_with('\\'))
}

/// Rejects `file.txt/` — a trailing separator on something that is not a
/// directory.
///
/// Resolution canonicalizes, and canonicalizing drops the trailing separator, so
/// `file.txt/` arrived at the operation indistinguishable from `file.txt` and
/// read, wrote and stat'd the file as though the slash had never been written.
/// The kernel would have refused it (`ENOTDIR`), which is what Node and Bun
/// surface because they hand the path over untouched; only `readDir` failed
/// here, because it is the one call whose syscall re-derives the requirement.
///
/// Checked against the resolved target rather than re-attaching the separator
/// for the kernel to judge: every operation downstream compares and joins these
/// paths, and a trailing separator would change what those comparisons mean.
///
/// A target that does not exist is left alone — the operation reports that
/// itself, and `mkdir("newdir/")` is a legitimate request to create one.
pub(crate) fn reject_trailing_slash_on_a_file(
    input: &str,
    resolved: &Path,
) -> Result<(), ProviderError> {
    if !has_trailing_separator(input) {
        return Ok(());
    }
    match std::fs::metadata(resolved) {
        Ok(md) if !md.is_dir() => Err(ProviderError::Coded {
            code: ErrorCode::NotDirectory,
            message: format!("{input}: not a directory (the trailing separator requires one)"),
        }),
        _ => Ok(()),
    }
}

/// The plain-path route (DECISIONS D229). It may only ever *accept*: these pin
/// down that it accepts exactly the paths the walk proves canonical and hands
/// every other one to the canonicalizing path — and that the answer is the one
/// that path gives.
#[cfg(all(test, unix))]
mod plain_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A jail `project/` holding `data/notes.txt`, beside an `outside/` holding
    /// `secret.txt`.
    fn scene(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("esrun-plain-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("project");
        let outside = base.join("outside");
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("data/notes.txt"), "notes").unwrap();
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();
        let root = crate::path::canonicalize(&root).unwrap();
        let outside = crate::path::canonicalize(&outside).unwrap();
        (base, root, outside)
    }

    fn jail(root: &Path) -> Jail {
        Jail::new(root, root)
    }

    /// esdev's development default (D233): the whole filesystem, added the way
    /// a typed path outside the jail is (D54). Outside the project is reached;
    /// inside it resolves exactly as the plain jail does, from the project
    /// root first; and the roots themselves still cannot be mutated.
    #[test]
    fn everywhere_reaches_outside_and_leaves_inside_alone() {
        let (base, root, outside) = scene("everywhere");
        let open = jail(&root)
            .with_read_allowlist(crate::PathAllowlist::everywhere())
            .with_write_allowlist(crate::PathAllowlist::everywhere());
        let secret = outside.join("secret.txt");
        let secret = secret.to_str().unwrap();
        assert!(
            jail(&root).jailed(secret, Access::Read).is_err(),
            "the plain jail"
        );
        assert!(open.jailed(secret, Access::Read).is_ok());
        assert!(open.jailed(secret, Access::Write).is_ok());
        assert_eq!(
            open.roots(Access::Read)[0],
            root,
            "the project root stays first"
        );
        assert_eq!(
            open.jailed("data/notes.txt", Access::Read).unwrap(),
            jail(&root).jailed("data/notes.txt", Access::Read).unwrap()
        );
        assert!(
            open.plain("data/notes.txt", "data/notes.txt", Access::Read, true)
                .is_some()
        );
        // A root is never a mutation's target — the filesystem's no more than
        // the project's.
        #[cfg(unix)]
        assert_eq!(
            open.admit(Path::new("/"), Access::Write),
            Err(Refusal::Root)
        );
        assert_eq!(open.admit(&root, Access::Write), Err(Refusal::Root));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_plain_path_is_pinned_without_resolution() {
        let (base, root, _) = scene("plain");
        let jail = jail(&root);
        // A `.` names nothing: the components are the same names, walked alike.
        for p in [
            "data/notes.txt",
            "data",
            "data/missing.txt",
            "./data/notes.txt",
            "data/./notes.txt",
        ] {
            let fast = jail.plain(p, p, Access::Read, true).expect(p);
            // The same pin the canonicalizing path produces.
            let full = anchor::anchor(
                &jail.jailed(p, Access::Read).unwrap(),
                jail.roots(Access::Read),
                None,
                p,
            )
            .unwrap();
            assert_eq!(fast.path(), full.path(), "{p}");
        }
        // Absolute, under the root: as plain as the relative spelling.
        let abs = root.join("data/notes.txt");
        let abs = abs.to_str().unwrap();
        assert!(jail.plain(abs, abs, Access::Read, true).is_some());
        assert_eq!(
            jail.anchored("data/notes.txt", Access::Read)
                .unwrap()
                .stat()
                .unwrap()
                .size,
            5
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn anything_the_walk_cannot_prove_is_left_to_resolution() {
        let (base, root, outside) = scene("unproven");
        symlink(root.join("data"), root.join("alias")).unwrap();
        symlink(root.join("data/notes.txt"), root.join("data/link.txt")).unwrap();
        symlink(&outside, root.join("out")).unwrap();
        let jail = jail(&root);
        let parent = root.parent().unwrap().join("outside/secret.txt");
        for p in [
            "",  // names nothing
            ".", // the root itself
            "data/../data/notes.txt",
            "data/",                  // a trailing separator
            "alias/notes.txt",        // a link in a directory
            "data/link.txt",          // a link at the final name, followed
            "out/secret.txt",         // a link leading out of the jail
            "missing/notes.txt",      // a directory that is not there
            parent.to_str().unwrap(), // outside every root
        ] {
            assert!(jail.plain(p, p, Access::Read, true).is_none(), "{p:?}");
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn the_answers_resolution_gives_are_unchanged() {
        let (base, root, _) = scene("answers");
        symlink(root.join("data"), root.join("alias")).unwrap();
        symlink(root.join("data/notes.txt"), root.join("data/link.txt")).unwrap();
        symlink(base.join("outside"), root.join("out")).unwrap();
        let jail = jail(&root);
        // A link inside the jail still works, through the full path.
        for p in ["alias/notes.txt", "data/link.txt"] {
            assert_eq!(
                jail.anchored(p, Access::Read).unwrap().stat().unwrap().size,
                5,
                "{p}"
            );
        }
        // One out of it is still the escape it always was.
        let escape = jail.anchored("out/secret.txt", Access::Read).unwrap_err();
        assert_eq!(escape.code(), Some(ErrorCode::JailEscape), "{escape}");
        std::fs::remove_dir_all(base).unwrap();
    }

    /// `remove` and `readLink` act on a link itself, so a link at the final name
    /// is plain for them — and it is the link that is pinned, not its target.
    #[test]
    fn a_link_at_the_final_name_is_plain_when_the_link_is_the_subject() {
        let (base, root, outside) = scene("nofollow");
        symlink(outside.join("secret.txt"), root.join("data/away.txt")).unwrap();
        let jail = jail(&root);
        let pinned = jail.plain("data/away.txt", "data/away.txt", Access::Write, false);
        assert_eq!(pinned.unwrap().path(), root.join("data/away.txt"));
        jail.remove_anchored("data/away.txt", Access::Write, false)
            .unwrap();
        assert!(
            outside.join("secret.txt").exists(),
            "the target is untouched"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn the_root_guard_and_the_scope_list_still_apply() {
        let (base, root, _) = scene("scoped");
        std::fs::create_dir_all(root.join("public")).unwrap();
        std::fs::write(root.join("public/index.html"), "hi").unwrap();
        let allow = PathAllowlist::parse(["public"], &root).unwrap();
        let jail = Jail::new(&root, &root).with_read_allowlist(allow);
        assert!(
            jail.plain("public/index.html", "public/index.html", Access::Read, true)
                .is_some()
        );
        // Outside the list: left to resolution, which refuses it as before.
        assert!(
            jail.plain("data/notes.txt", "data/notes.txt", Access::Read, true)
                .is_none()
        );
        assert!(jail.anchored("data/notes.txt", Access::Read).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }

    /// A component swapped for a link before the call: the walk refuses to
    /// follow it, and resolution then sees where it leads and refuses that.
    #[test]
    fn a_directory_swapped_for_a_link_is_refused_not_followed() {
        let (base, root, outside) = scene("swapped");
        std::fs::rename(root.join("data"), root.join("data.real")).unwrap();
        symlink(&outside, root.join("data")).unwrap();
        std::fs::write(outside.join("notes.txt"), "outside").unwrap();
        let jail = jail(&root);
        assert!(
            jail.plain("data/notes.txt", "data/notes.txt", Access::Read, true)
                .is_none()
        );
        let refused = jail.anchored("data/notes.txt", Access::Read).unwrap_err();
        assert_eq!(refused.code(), Some(ErrorCode::JailEscape), "{refused}");
        std::fs::remove_dir_all(base).unwrap();
    }
}

#[cfg(test)]
mod root_from_base_tests {
    use super::Jail;

    /// The working directory, from the entry's: what `runtime:workers` keeps
    /// durable state under (D129), in both binaries.
    #[test]
    fn the_root_is_named_relative_to_the_base() {
        let root = std::env::temp_dir().join("esrun-jail-root-from-base");
        std::fs::create_dir_all(root.join("dist/server")).unwrap();
        assert_eq!(
            Jail::new(&root, &root).root_from_base().as_deref(),
            Some(".")
        );
        assert_eq!(
            Jail::new(root.join("dist"), &root)
                .root_from_base()
                .as_deref(),
            Some("..")
        );
        assert_eq!(
            Jail::new(root.join("dist/server"), &root)
                .root_from_base()
                .as_deref(),
            Some("../..")
        );
        // A base outside the root has no answer, rather than a wrong one.
        assert_eq!(
            Jail::new(std::env::temp_dir(), &root).root_from_base(),
            None
        );
    }
}

#[cfg(all(test, unix))]
mod beneath_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::fs::symlink;

    /// A project with two sibling directories `a/` and `b/`, a file `x.txt`
    /// beside them, and an `outside/` next to the project.
    fn scene(name: &str) -> (PathBuf, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("esrun-beneath-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("project");
        for dir in ["a/sub", "b"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::create_dir_all(base.join("outside")).unwrap();
        std::fs::write(root.join("a/a.txt"), "A").unwrap();
        std::fs::write(root.join("b/b.txt"), "B").unwrap();
        std::fs::write(root.join("x.txt"), "X").unwrap();
        std::fs::write(base.join("outside/secret.txt"), "S").unwrap();
        (base, crate::path::canonicalize(&root).unwrap())
    }

    fn read(jail: &Jail, p: &str) -> Result<String, ProviderError> {
        let mut text = String::new();
        jail.anchored(p, Access::Read)?
            .open()?
            .read_to_string(&mut text)
            .unwrap();
        Ok(text)
    }

    fn write(jail: &Jail, p: &str, text: &str) -> Result<(), ProviderError> {
        jail.anchored(p, Access::Write)?
            .create(false)?
            .write_all(text.as_bytes())
            .unwrap();
        Ok(())
    }

    /// The review's F20 scene: links in one preopen to a sibling, to the
    /// project beside it and to outside the project. Each is a path beneath
    /// `a` as written and somewhere else as resolved, and the sub-jail judges
    /// the resolved one — reads and writes alike.
    #[test]
    fn a_link_out_of_the_directory_is_refused_for_reads_and_writes() {
        let (base, root) = scene("links");
        symlink("../b/b.txt", root.join("a/to-b")).unwrap();
        symlink("../x.txt", root.join("a/to-x")).unwrap();
        symlink(base.join("outside/secret.txt"), root.join("a/to-out")).unwrap();
        symlink("../b", root.join("a/dir-b")).unwrap();
        let a = Jail::new(&root, &root).beneath("a").unwrap();

        for p in [
            "to-b",
            "to-x",
            "to-out",
            "dir-b/b.txt",
            "../b/b.txt",
            "/etc/passwd",
        ] {
            let error = read(&a, p).expect_err(p);
            assert_eq!(error.code(), Some(ErrorCode::JailEscape), "{p}: {error}");
            let error = write(&a, p, "CLOBBER").expect_err(p);
            assert_eq!(error.code(), Some(ErrorCode::JailEscape), "{p}: {error}");
        }
        assert_eq!(std::fs::read_to_string(root.join("b/b.txt")).unwrap(), "B");
        assert_eq!(std::fs::read_to_string(root.join("x.txt")).unwrap(), "X");
        let secret = std::fs::read_to_string(base.join("outside/secret.txt")).unwrap();
        assert_eq!(secret, "S");
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn a_link_that_stays_beneath_is_followed() {
        let (base, root) = scene("inside");
        symlink("a.txt", root.join("a/alias")).unwrap();
        symlink("../a.txt", root.join("a/sub/up")).unwrap();
        let a = Jail::new(&root, &root).beneath("a").unwrap();
        assert_eq!(read(&a, "alias").unwrap(), "A");
        assert_eq!(read(&a, "sub/up").unwrap(), "A");
        assert_eq!(read(&a, "sub/../a.txt").unwrap(), "A");
        // Not followed when asked not to: the link itself, reported as one.
        let link = a
            .anchored_nofollow("alias", Access::Read)
            .unwrap()
            .lstat()
            .unwrap();
        assert!(link.is_symlink && !link.is_file);
        let file = a
            .anchored_nofollow("a.txt", Access::Read)
            .unwrap()
            .lstat()
            .unwrap();
        assert!(!file.is_symlink && file.is_file && file.size == 1);
        std::fs::remove_dir_all(&base).ok();
    }

    /// The root is held by descriptor from the moment it was pinned. Replacing
    /// `a` with a link to the sibling afterwards redirects nothing: what is
    /// reached is the pinned directory (now `a-old`) or nothing at all, never
    /// the sibling the link names.
    #[test]
    fn replacing_the_directory_afterwards_does_not_move_the_jail() {
        let (base, root) = scene("swap");
        let a = Jail::new(&root, &root).beneath("a").unwrap();
        std::fs::rename(root.join("a"), root.join("a-old")).unwrap();
        symlink("b", root.join("a")).unwrap();
        assert!(
            read(&a, "b.txt").is_err(),
            "b.txt was read through the swap"
        );
        assert_eq!(read(&a, "a.txt").unwrap(), "A");
        if write(&a, "new.txt", "N").is_ok() {
            assert!(root.join("a-old/new.txt").exists());
        }
        assert!(!root.join("b/new.txt").exists());
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn nested_and_scoped_jails_only_narrow() {
        let (base, root) = scene("narrow");
        let parent = Jail::new(&root, &root);
        // Nested: `..` out of the sub-directory is out of the jail, even though
        // it is still inside the parent sub-jail.
        let sub = parent.beneath("a").unwrap().beneath("sub").unwrap();
        let error = read(&sub, "../a.txt").expect_err("climbed out of a nested jail");
        assert_eq!(error.code(), Some(ErrorCode::JailEscape), "{error}");

        // Scope lists carry over: under --allow-read=a, a jail beneath the
        // root still reads only `a`, and one beneath `a` cannot be written.
        let scoped = Jail::new(&root, &root)
            .with_read_allowlist(PathAllowlist::parse(["a"], &root).unwrap())
            .with_write_allowlist(PathAllowlist::parse(["b"], &root).unwrap());
        let whole = scoped.beneath(".").unwrap();
        assert_eq!(read(&whole, "a/a.txt").unwrap(), "A");
        let error = read(&whole, "x.txt").expect_err("read outside the list");
        assert_eq!(error.code(), Some(ErrorCode::PermissionDenied), "{error}");
        let a = scoped.beneath("a").unwrap();
        assert!(write(&a, "w.txt", "W").is_err());
        let b = scoped.beneath("b").unwrap();
        write(&b, "w.txt", "W").unwrap();
        assert!(read(&b, "w.txt").is_err());

        // Admitted for writing only, when only the write grant reaches it: a
        // directory outside the project named by --allow-write (D54).
        let outside = crate::path::canonicalize(base.join("outside")).unwrap();
        let granted = Jail::new(&root, &root).with_write_allowlist(
            PathAllowlist::parse([outside.to_string_lossy()], &root).unwrap(),
        );
        let out = granted.beneath(&outside.to_string_lossy()).unwrap();
        write(&out, "w.txt", "W").unwrap();
        let error = read(&out, "secret.txt").expect_err("read with only a write grant");
        assert_eq!(error.code(), Some(ErrorCode::JailEscape), "{error}");

        // Outside every root, a file, or a link is not a directory to pin.
        assert!(parent.beneath("x.txt").is_err());
        let Err(error) = parent.beneath("../outside") else {
            panic!("pinned outside the jail")
        };
        assert_eq!(error.code(), Some(ErrorCode::JailEscape), "{error}");
        std::fs::remove_dir_all(&base).ok();
    }
}
