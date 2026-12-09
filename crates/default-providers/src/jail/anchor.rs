//! Resolving a path to the **directory it lives in, held open** — and acting
//! there by descriptor rather than by name.
//!
//! # The window this closes
//!
//! Every jailed operation used to be two steps that named the same file twice:
//!
//! ```text
//!   confine("data/notes.txt")  ->  /project/data/notes.txt      (checked)
//!   std::fs::write("/project/data/notes.txt", …)                (used)
//! ```
//!
//! Between them the filesystem is mutable, and a *name* is not a file. A guest
//! running two operations at once can replace `data` with a symlink to `/etc`
//! after the check and before the use, and the second step follows the new
//! `data` — the check having been about the old one. The jail reports success
//! and the bytes land outside it.
//!
//! It was never nanoseconds, either: [`jailed`](crate::system_fs) resolves
//! eagerly, before the future is constructed, and the syscall then happens a
//! poll and a blocking-pool handoff later. The window spans a scheduling
//! round-trip, which is an eternity to a thread that is trying to win it.
//!
//! # Why a descriptor closes it and a better check cannot
//!
//! No amount of re-checking helps, because the *last* thing to happen is always
//! the kernel resolving the path again for the syscall. The only fix is to stop
//! handing the kernel a path.
//!
//! A file descriptor refers to an **inode**, not to a name. Once this module
//! holds one for `/project/data`, renaming `data`, deleting it, or replacing it
//! with a symlink changes nothing about where the descriptor points — so an
//! `openat(fd, "notes.txt", …)` writes into the directory that was checked, or
//! it fails. There is no third outcome for an attacker to steer towards.
//!
//! # How the walk itself stays honest
//!
//! The path handed here is already canonical: [`confine`](crate::system_fs)
//! resolved every symlink in it and proved the result sits under a root. So no
//! component of it *should* be a symlink — and the walk opens each one with
//! `O_NOFOLLOW`, which turns "should not" into "cannot". A component that has
//! become a symlink since the check is the attack in progress, and it is
//! reported as a jail escape rather than followed.
//!
//! Each directory is opened from the previous descriptor, never from a path, so
//! the chain from the root down is pinned link by link. What the caller ends up
//! holding is the parent, and the final name to use inside it.
//!
//! # What this does not cover
//!
//! **Windows.** There is no `*at` family there; the equivalent is `NtCreateFile`
//! with `RootDirectory` in its `OBJECT_ATTRIBUTES`, which is ntdll surface that
//! neither `std` nor `rustix` exposes. The fallback below is the old
//! path-based behaviour, and is marked as such rather than quietly pretending.
//!
//! **Hard links.** `O_NOFOLLOW` sees a symlink; nothing sees a hard link,
//! because a hard link *is* the file. A guest that could hard-link an outside
//! file to a name inside the jail would defeat the final `openat` — which is
//! why there is no `link()` operation in `runtime:fs`, and why adding one would
//! need more than an afternoon's thought.
//!
//! **Mount points.** A bind mount appearing mid-walk would be followed. Placing
//! one needs privileges no guest of this runtime has.

use std::ffi::OsString;
#[cfg(unix)]
use std::path::Component;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use es_runtime_common::ErrorCode;
use es_runtime_providers::ProviderError;

/// A checked path, pinned to where it was checked: the parent directory as an
/// open descriptor, and the final name to act on inside it.
///
/// The `path` it came from is kept for **metadata reads only**. Nothing in this
/// module reaches a file through it — that is the whole point of the type. What
/// an error names is `shown`, the path as the program wrote it: `path` is
/// canonical, and a canonical path is not something a message may repeat
/// (D141).
#[derive(Debug)]
pub struct Anchored {
    #[cfg(unix)]
    parent: std::os::fd::OwnedFd,
    /// Windows has no `*at`: the parent is a path, and the race stays open.
    #[cfg(not(unix))]
    parent: PathBuf,
    name: OsString,
    path: PathBuf,
    shown: String,
}

impl Anchored {
    /// What it resolved to. For metadata — never to open anything with, and
    /// never to put in a message.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The path as the program wrote it — what an error about it names.
    pub fn shown(&self) -> &str {
        &self.shown
    }
}

/// The access a [`Anchored::open_mode`] open asks for — the combination a
/// `SyncOpenOptions` can express, which is richer than the read-only `open` and
/// write-only `create` the async provider happens to need (read+write, `O_EXCL`).
#[derive(Debug, Clone, Copy)]
pub struct OpenMode {
    /// Open for reading.
    pub read: bool,
    /// Open for writing.
    pub write: bool,
    /// Append rather than overwrite.
    pub append: bool,
    /// Truncate an existing file to zero length.
    pub truncate: bool,
    /// Create the file if it does not exist.
    pub create: bool,
    /// Fail if the file already exists (implies `create`).
    pub create_new: bool,
}

/// A root held open since the jail was built (DECISIONS D272), for a jail
/// whose root is not configuration but a directory inside another jail — a
/// WASI preopen. The walk starts from this descriptor instead of opening the
/// root by path, so a root renamed away or replaced with a link afterwards
/// changes nothing about where an operation lands.
///
/// On Windows it holds nothing yet: the walk there is by path, and the race
/// that leaves open is D83's.
#[derive(Debug)]
pub struct Pin {
    /// The root as it was canonicalized when pinned — which of a jail's roots
    /// this descriptor stands for.
    #[cfg(unix)]
    pub(super) path: PathBuf,
    #[cfg(unix)]
    pub(super) fd: std::os::fd::OwnedFd,
}

/// Opens the root a walk starts from: the pinned descriptor when `root` is the
/// one `pin` holds, otherwise the configured path.
#[cfg(unix)]
fn open_root(root: &Path, pin: Option<&Pin>) -> rustix::io::Result<std::os::fd::OwnedFd> {
    use rustix::fs::{CWD, Mode, OFlags, openat};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    match pin {
        Some(pin) if pin.path == root => openat(&pin.fd, ".", flags, Mode::empty()),
        _ => openat(CWD, root, flags, Mode::empty()),
    }
}

/// A component of the path was replaced while it was being used.
///
/// Reported as an escape rather than as an I/O error because that is what it
/// is: something arranged for this path to lead somewhere the check did not
/// agree to, and the only reason it did not is that this walk refused to follow
/// it.
#[cfg(unix)]
pub(super) fn swapped(shown: &str) -> ProviderError {
    ProviderError::Coded {
        code: ErrorCode::JailEscape,
        message: format!(
            "{shown}: a directory in this path was replaced while the path was being used, \
             so the operation was refused rather than followed to wherever it now leads"
        ),
    }
}

/// An ordinary I/O failure, mapped the way the rest of the provider maps them
/// so a caller sees the same `ERR_*` whichever path reached the syscall.
pub(super) fn failed(shown: &str, err: std::io::Error) -> ProviderError {
    ProviderError::from_io(shown, &err)
}

/// Pins `real` — a path [`confine`](crate::system_fs) has already resolved and
/// admitted — to the directory it resolved in.
///
/// `roots` is the set it was admitted under; the walk starts at whichever of
/// them contains it, so only the part of the path the guest had any say over is
/// walked component by component. `shown` is the path as the program wrote it,
/// and the only one an error names.
#[cfg(unix)]
pub fn anchor(
    real: &Path,
    roots: &[PathBuf],
    pin: Option<&Pin>,
    shown: &str,
) -> Result<Anchored, ProviderError> {
    use rustix::fs::{CWD, Mode, OFlags, openat};

    let Some(root) = roots.iter().find(|root| real.starts_with(root)) else {
        // `confine` admitted it, so this cannot happen — and if it ever does,
        // refusing is the only safe reading of "I do not know which root this
        // is under".
        return Err(swapped(shown));
    };

    let inside = real.strip_prefix(root).map_err(|_| swapped(shown))?;

    // The root is configuration, not guest input: it is canonicalized once when
    // the provider is built, and following a symlink *to* it is how `/tmp`
    // works on macOS. Everything below it is walked with `NOFOLLOW`.
    let opened = open_root(root, pin);
    let mut dir = match opened {
        Ok(dir) => dir,
        // A root that is a file the command line granted — or one not created
        // yet — has no directory to pin (D243). Asked for itself, it is pinned
        // the way any file is: by the directory it is named in, which is
        // configuration too. Its own name is then acted on with `NOFOLLOW`,
        // like every final name here.
        Err(rustix::io::Errno::NOTDIR | rustix::io::Errno::NOENT)
            if inside.as_os_str().is_empty() =>
        {
            let (Some(parent), Some(name)) = (root.parent(), root.file_name()) else {
                return Err(swapped(shown));
            };
            let parent = openat(
                CWD,
                parent,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| failed(shown, e.into()))?;
            return Ok(Anchored {
                parent,
                name: name.to_os_string(),
                path: real.to_path_buf(),
                shown: shown.to_string(),
            });
        }
        Err(e) => return Err(failed(shown, e.into())),
    };
    let mut components = inside.components().peekable();
    // The root itself: nothing to walk, and nothing to name inside it. Callers
    // that mutate have already refused this case; a read of it is `.`.
    let mut name = OsString::from(".");

    while let Some(component) = components.next() {
        let Component::Normal(part) = component else {
            // `confine` returns a canonical path, so `.`, `..`, a prefix or a
            // second root cannot appear. One that does means the assumption
            // this walk rests on is wrong, and the answer to that is to stop.
            return Err(swapped(shown));
        };
        if components.peek().is_none() {
            name = part.to_os_string();
            break;
        }
        dir = openat(
            &dir,
            part,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| refusal(&dir, part, shown, e))?;
    }

    Ok(Anchored {
        parent: dir,
        name,
        path: real.to_path_buf(),
        shown: shown.to_string(),
    })
}

/// [`anchor`] for a path **as the program wrote it**, which is only safe to
/// call because the walk itself proves the path canonical (DECISIONS D229).
///
/// `abs` must lie under `root` and have only normal components below it — the
/// caller checks that lexically. Every directory is then opened from the one
/// above with `NOFOLLOW`, as [`anchor`] does, and when `follow_final` (the
/// operation acts on what the name points at, not on a link there) the final
/// name is `lstat`ed and must not be a symlink. If both hold, no component of
/// `abs` is a link, so `abs` is its own canonical form and the jail's checks
/// on it were the checks `confine` would have made.
///
/// `None` for anything else — a link anywhere, a missing or unreadable
/// directory, any error — and the caller takes the canonicalizing path, which
/// reports it the way it always has. This never decides a refusal.
#[cfg(unix)]
pub fn anchor_plain(
    abs: &Path,
    root: &Path,
    pin: Option<&Pin>,
    shown: &str,
    follow_final: bool,
) -> Option<Anchored> {
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat, statat};
    use rustix::io::Errno;

    let inside = abs.strip_prefix(root).ok()?;
    let mut components = inside.components().peekable();
    let mut dir = open_root(root, pin).ok()?;
    let mut name = None;
    while let Some(component) = components.next() {
        let Component::Normal(part) = component else {
            return None;
        };
        if components.peek().is_none() {
            name = Some(part.to_os_string());
            break;
        }
        dir = openat(
            &dir,
            part,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
    }
    // The root itself has no final name; it is the canonicalizing path's case.
    let name = name?;
    if follow_final {
        match statat(&dir, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink => return None,
            // Not there: created, or reported missing, by the operation itself —
            // exactly what `confine` hands it for a name that does not exist yet.
            Ok(_) | Err(Errno::NOENT) => {}
            Err(_) => return None,
        }
    }
    Some(Anchored {
        parent: dir,
        name,
        path: abs.to_path_buf(),
        shown: shown.to_string(),
    })
}

/// Why a component would not open, told apart from the outside.
///
/// `NOFOLLOW` refuses a symlink whatever else is going on, but *which* error it
/// picks depends on the flags and the platform: with `O_DIRECTORY` as well,
/// Linux says `ENOTDIR` and not `ELOOP`, and `ENOTDIR` is equally what a plain
/// file in the middle of a path says. Both are refusals and neither follows
/// anything — but "a directory was replaced under you" and "you wrote
/// `notes.txt/x`" are different things to be told, so the one syscall it takes
/// to know which is worth spending on the error path.
#[cfg(unix)]
fn refusal(
    dir: &std::os::fd::OwnedFd,
    part: &std::ffi::OsStr,
    shown: &str,
    err: rustix::io::Errno,
) -> ProviderError {
    use rustix::io::Errno;
    // BSD and macOS say `EMLINK` where Linux says `ELOOP`.
    let maybe_swapped = matches!(err, Errno::LOOP | Errno::MLINK | Errno::NOTDIR);
    if maybe_swapped {
        let link = rustix::fs::statat(dir, part, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).is_ok_and(
            |stat| {
                rustix::fs::FileType::from_raw_mode(stat.st_mode) == rustix::fs::FileType::Symlink
            },
        );
        if link {
            return swapped(shown);
        }
    }
    failed(shown, err.into())
}

/// Windows: no `*at`, so the path is carried as it always was and the race
/// stays open. Stated in one place rather than implied by its absence.
#[cfg(not(unix))]
pub fn anchor(
    real: &Path,
    _roots: &[PathBuf],
    _pin: Option<&Pin>,
    shown: &str,
) -> Result<Anchored, ProviderError> {
    let parent = real.parent().unwrap_or(real).to_path_buf();
    let name = real
        .file_name()
        .map_or_else(|| OsString::from("."), std::ffi::OsStr::to_os_string);
    Ok(Anchored {
        parent,
        name,
        path: real.to_path_buf(),
        shown: shown.to_string(),
    })
}

// --- acting inside the pinned directory --------------------------------------
//
// Every one of these names the file by `self.name` **relative to the descriptor**
// this type is holding. None of them takes a path, and that is not a style
// choice: a path argument here would resolve from the root again at syscall
// time and give back the window the type exists to close.

#[cfg(unix)]
impl Anchored {
    /// Opens the final name for writing, creating it if it is not there.
    ///
    /// `NOFOLLOW`, so a symlink that has appeared at the name since the check is
    /// refused rather than written through. That is not the same guard as the
    /// walk's: this one is about the *file*, and it is what stops a link dropped
    /// at the last component from redirecting the bytes.
    pub fn create(&self, append: bool) -> Result<std::fs::File, ProviderError> {
        use rustix::fs::{Mode, OFlags, openat};
        let mut flags = OFlags::WRONLY | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        flags |= if append {
            OFlags::APPEND
        } else {
            OFlags::TRUNC
        };
        let fd = openat(
            &self.parent,
            self.name.as_os_str(),
            flags,
            Mode::from(0o666),
        )
        .map_err(|e| self.io(e))?;
        Ok(std::fs::File::from(fd))
    }

    /// Opens the final name for reading, refusing a symlink that has appeared
    /// at it.
    pub fn open(&self) -> Result<std::fs::File, ProviderError> {
        use rustix::fs::{Mode, OFlags, openat};
        let fd = openat(
            &self.parent,
            self.name.as_os_str(),
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .map_err(|e| self.io(e))?;
        Ok(std::fs::File::from(fd))
    }

    /// Opens the final name with exactly the access `mode` names, refusing a
    /// symlink swapped in at it.
    ///
    /// [`open`](Self::open) and [`create`](Self::create) are the two shapes the
    /// async provider needs; this is the general form, because `runtime:wasi`
    /// hands the provider a read+write+`O_EXCL` combination neither covers. The
    /// `NOFOLLOW` here is the same guarantee: a link that appeared at the *last*
    /// component since the check is refused, so it cannot redirect the bytes.
    pub fn open_mode(&self, mode: OpenMode) -> Result<std::fs::File, ProviderError> {
        use rustix::fs::{Mode, OFlags, openat};
        if !(mode.read || mode.write || mode.append || mode.create || mode.create_new) {
            return Err(failed(
                &self.shown,
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "open requires at least one of read, write, append or create",
                ),
            ));
        }
        let mut flags = OFlags::CLOEXEC | OFlags::NOFOLLOW;
        flags |= match (mode.read, mode.write) {
            (true, true) => OFlags::RDWR,
            (false, true) => OFlags::WRONLY,
            _ => OFlags::RDONLY,
        };
        if mode.append {
            flags |= OFlags::APPEND;
        }
        if mode.truncate {
            flags |= OFlags::TRUNC;
        }
        if mode.create_new {
            flags |= OFlags::CREATE | OFlags::EXCL;
        } else if mode.create {
            flags |= OFlags::CREATE;
        }
        let fd = openat(
            &self.parent,
            self.name.as_os_str(),
            flags,
            Mode::from(0o666),
        )
        .map_err(|e| self.io(e))?;
        Ok(std::fs::File::from(fd))
    }

    /// Opens it as a directory, without following a link at its name — what a
    /// pinned tree holds (D180).
    pub fn open_dir(&self) -> Result<std::os::fd::OwnedFd, ProviderError> {
        use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat, statat};
        use rustix::io::Errno;
        openat(
            &self.parent,
            self.name.as_os_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| {
            // Linux answers `ENOTDIR` for a link opened with `O_DIRECTORY`,
            // where the BSDs say `ELOOP`; either way, a link is the refusal.
            let link = matches!(e, Errno::LOOP | Errno::MLINK | Errno::NOTDIR)
                && statat(
                    &self.parent,
                    self.name.as_os_str(),
                    AtFlags::SYMLINK_NOFOLLOW,
                )
                .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Symlink);
            if link {
                ProviderError::Coded {
                    code: ErrorCode::JailEscape,
                    message: format!(
                        "{}: is a symbolic link; a directory written to is not reached through one",
                        self.shown
                    ),
                }
            } else {
                self.io(e)
            }
        })
    }

    /// Opens it for writing **without** creating or truncating — what
    /// `truncate()` and `chmod()` need a descriptor for.
    fn open_write(&self) -> Result<std::fs::File, ProviderError> {
        use rustix::fs::{Mode, OFlags, openat};
        let fd = openat(
            &self.parent,
            self.name.as_os_str(),
            OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .map_err(|e| self.io(e))?;
        Ok(std::fs::File::from(fd))
    }

    pub fn mkdir(&self) -> Result<(), ProviderError> {
        rustix::fs::mkdirat(
            &self.parent,
            self.name.as_os_str(),
            rustix::fs::Mode::from(0o777),
        )
        .map_err(|e| self.io(e))
    }

    /// Removes the name. `directory` picks between the two syscalls Unix has
    /// for it, which is a distinction the caller has already had to make.
    pub fn unlink(&self, directory: bool) -> Result<(), ProviderError> {
        let flags = if directory {
            rustix::fs::AtFlags::REMOVEDIR
        } else {
            rustix::fs::AtFlags::empty()
        };
        rustix::fs::unlinkat(&self.parent, self.name.as_os_str(), flags).map_err(|e| self.io(e))
    }

    /// Creates a symbolic link at the name, holding `target` verbatim.
    pub fn symlink_to(&self, target: &Path) -> Result<(), ProviderError> {
        rustix::fs::symlinkat(target, &self.parent, self.name.as_os_str()).map_err(|e| self.io(e))
    }

    /// Reads the link stored at the name.
    pub fn read_link(&self) -> Result<PathBuf, ProviderError> {
        use std::os::unix::ffi::OsStringExt;
        let target = rustix::fs::readlinkat(&self.parent, self.name.as_os_str(), Vec::new())
            .map_err(|e| self.io(e))?;
        Ok(PathBuf::from(OsString::from_vec(target.into_bytes())))
    }

    /// Renames into `destination` — **both ends pinned**, so neither parent can
    /// be swapped out from under the move.
    pub fn rename_to(&self, destination: &Anchored) -> Result<(), ProviderError> {
        rustix::fs::renameat(
            &self.parent,
            self.name.as_os_str(),
            &destination.parent,
            destination.name.as_os_str(),
        )
        .map_err(|e| self.io(e))
    }

    /// Sets the length of the file at the name.
    pub fn truncate(&self, len: u64) -> Result<(), ProviderError> {
        let file = self.open_write()?;
        rustix::fs::ftruncate(&file, len).map_err(|e| self.io(e))
    }

    /// Sets the permission bits of the file at the name.
    ///
    /// Through a descriptor rather than `fchmodat`, because Linux's
    /// `AT_SYMLINK_NOFOLLOW` is unimplemented there — so the portable way to
    /// say "this file, not whatever a link at this name points at" is to open
    /// it `NOFOLLOW` and set the mode on what came back.
    pub fn chmod(&self, mode: u32) -> Result<(), ProviderError> {
        use rustix::fs::{Mode, OFlags, openat};
        let fd = openat(
            &self.parent,
            self.name.as_os_str(),
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .map_err(|e| self.io(e))?;
        // `mode` is a `u32`, as `PermissionsExt::mode` gives it — but `Mode` is
        // built from `RawMode`, which is `mode_t`: `u32` on Linux and `u16` on
        // macOS and the BSDs. `Mode::from` therefore only compiles on the
        // platforms where those agree. Casting to `RawMode` names the target's
        // width, and the permission bits this carries fit in twelve either way.
        let bits = mode as rustix::fs::RawMode;
        rustix::fs::fchmod(&fd, Mode::from_raw_mode(bits)).map_err(|e| self.io(e))
    }

    /// Whether the name is a directory, without following a link at it.
    pub fn is_dir(&self) -> Result<bool, ProviderError> {
        let stat = rustix::fs::statat(
            &self.parent,
            self.name.as_os_str(),
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(|e| self.io(e))?;
        Ok(rustix::fs::FileType::from_raw_mode(stat.st_mode) == rustix::fs::FileType::Directory)
    }

    /// Removes the name and everything under it, **descending by descriptor**.
    ///
    /// `remove_dir_all` walks by path, which is a fresh resolution at every
    /// level — so a directory swapped for a link mid-delete redirects the
    /// deletion, and a deletion is the one operation you cannot take back. Here
    /// each subdirectory is opened from its parent's descriptor with
    /// `NOFOLLOW`, and each entry is unlinked relative to the descriptor it was
    /// listed from. Nothing outside the tree that was opened can be reached,
    /// whatever happens to the names while it runs.
    pub fn remove_tree(&self) -> Result<(), ProviderError> {
        use rustix::fs::{Mode, OFlags, openat};
        let dir = openat(
            &self.parent,
            self.name.as_os_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| self.io(e))?;
        self.empty(&dir, 0)?;
        self.unlink(true)
    }

    /// One level of [`remove_tree`](Self::remove_tree): empties `dir`, which is
    /// already open, and leaves the directory itself for the caller to unlink.
    ///
    /// `depth` is a guard rather than a limit anyone should reach. The walk
    /// recurses, and a tree deep enough to exhaust the stack would otherwise
    /// abort the process — which is a worse answer than refusing.
    fn empty(&self, dir: &std::os::fd::OwnedFd, depth: u32) -> Result<(), ProviderError> {
        empty(dir, &self.shown, depth)
    }

    fn io(&self, err: rustix::io::Errno) -> ProviderError {
        match err {
            // A link where a file was expected, at the last component. The walk
            // catches the same thing one level up; this catches it here.
            rustix::io::Errno::LOOP | rustix::io::Errno::MLINK => swapped(&self.shown),
            other => failed(&self.shown, other.into()),
        }
    }
}

// --- reading inside the pinned directory --------------------------------------
//
// The same rule as the mutations above, for the operations that only *look*:
// `stat`, `readDir`, a glob scan, a temp entry's parent. Looking through a
// swapped directory hands the guest a listing or the size of a file outside the
// jail, which is a smaller catastrophe than writing there and still one.

/// What a link found at the final name means to an operation that looks.
///
/// The path is canonical, so a link at its last component is either dangling
/// (canonicalizing it failed, and the name was kept literally) or was swapped
/// in since the check. Following it is wrong either way. Answering "not found"
/// is what following a dangling link reports, and it says nothing about
/// whatever a swapped one points at.
#[cfg(unix)]
fn not_found(shown: &str) -> ProviderError {
    failed(shown, std::io::Error::from(std::io::ErrorKind::NotFound))
}

/// Metadata of an open descriptor — a pinned root (D272).
#[cfg(unix)]
pub(super) fn stat_fd(
    fd: &std::os::fd::OwnedFd,
    shown: &str,
) -> Result<es_runtime_providers::FileStat, ProviderError> {
    rustix::fs::fstat(fd)
        .map(|stat| file_stat(&stat))
        .map_err(|e| failed(shown, e.into()))
}

/// A [`FileStat`](es_runtime_providers::FileStat) from a `stat` the walk made.
#[cfg(unix)]
fn file_stat(stat: &rustix::fs::Stat) -> es_runtime_providers::FileStat {
    use rustix::fs::FileType;
    let kind = FileType::from_raw_mode(stat.st_mode);
    // Before the epoch has no `mtime_ms`, as `SystemTime::duration_since`
    // reports it for the path-based arm.
    #[allow(clippy::unnecessary_cast)] // `time_t`/`c_long` widths differ by target
    let (secs, nanos) = (stat.st_mtime as i64, stat.st_mtime_nsec as i64);
    let mtime_ms = (secs >= 0).then(|| secs as f64 * 1000.0 + nanos as f64 / 1_000_000.0);
    es_runtime_providers::FileStat {
        #[allow(clippy::unnecessary_cast)]
        size: stat.st_size as u64,
        is_file: kind == FileType::RegularFile,
        is_dir: kind == FileType::Directory,
        is_symlink: false,
        mtime_ms,
    }
}

#[cfg(unix)]
impl Anchored {
    /// Metadata of the file at the name, read in the pinned directory.
    ///
    /// `NOFOLLOW`, and a link found there is "not found" (see [`not_found`]):
    /// the jail already resolved every link that was there when it checked.
    pub fn stat(&self) -> Result<es_runtime_providers::FileStat, ProviderError> {
        use rustix::fs::{AtFlags, FileType, statat};
        let stat = statat(
            &self.parent,
            self.name.as_os_str(),
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(|e| failed(&self.shown, e.into()))?;
        if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink {
            return Err(not_found(&self.shown));
        }
        Ok(file_stat(&stat))
    }

    /// Metadata of the name itself: a link is reported as the link it is
    /// (`is_symlink`), not followed and not refused — what WASI's
    /// `path_filestat_get` without `SYMLINK_FOLLOW` asks for (D272).
    pub fn lstat(&self) -> Result<es_runtime_providers::FileStat, ProviderError> {
        use rustix::fs::{AtFlags, FileType, statat};
        let stat = statat(
            &self.parent,
            self.name.as_os_str(),
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(|e| failed(&self.shown, e.into()))?;
        let mut out = file_stat(&stat);
        out.is_symlink = FileType::from_raw_mode(stat.st_mode) == FileType::Symlink;
        Ok(out)
    }

    /// Opens the name as a directory to read, refusing a link at it.
    fn open_listing(&self) -> Result<std::os::fd::OwnedFd, ProviderError> {
        use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat, statat};
        openat(
            &self.parent,
            self.name.as_os_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| {
            let link = statat(
                &self.parent,
                self.name.as_os_str(),
                AtFlags::SYMLINK_NOFOLLOW,
            )
            .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Symlink);
            if link {
                not_found(&self.shown)
            } else {
                failed(&self.shown, e.into())
            }
        })
    }

    /// The entries of the directory at the name, listed from a descriptor.
    pub fn list(&self) -> Result<Vec<es_runtime_providers::DirEntry>, ProviderError> {
        let dir = self.open_listing()?;
        let mut out = Vec::new();
        for (name, kind) in entries(&dir, &self.shown)? {
            out.push(es_runtime_providers::DirEntry {
                name: name.to_string_lossy().into_owned(),
                is_file: kind == rustix::fs::FileType::RegularFile,
                is_dir: kind == rustix::fs::FileType::Directory,
                is_symlink: kind == rustix::fs::FileType::Symlink,
            });
        }
        Ok(out)
    }

    /// Everything beneath the directory at the name, depth first, each as its
    /// path relative to that directory and its type — **without following a
    /// link**, at any level.
    ///
    /// What a glob scan walks when it was not asked to follow links. A path
    /// walk opens every subdirectory by name, so a directory swapped for a link
    /// partway through lists whatever the link points at; this one opens each
    /// child from its parent's descriptor with `NOFOLLOW`, and a link is listed
    /// as the link it is.
    pub fn walk(&self) -> Result<Vec<(PathBuf, rustix::fs::FileType)>, ProviderError> {
        let dir = self.open_listing()?;
        let mut out = Vec::new();
        walk(&dir, Path::new(""), &self.shown, 0, &mut out)?;
        Ok(out)
    }

    /// Creates an entry with an unpredictable name — `prefix` and random hex —
    /// inside the directory at the name, and returns its path.
    ///
    /// Created **exclusively** (`O_EXCL`, or `mkdirat`) and by descriptor: a
    /// name that is already taken is tried again rather than opened, and the
    /// directory it lands in is the one the jail checked. Owner-only, as a
    /// temp entry is everywhere else.
    pub fn make_temp(&self, prefix: &str, directory: bool) -> Result<PathBuf, ProviderError> {
        use rustix::fs::{Mode, OFlags, mkdirat, openat};
        use rustix::io::Errno;
        let dir = self.open_listing()?;
        for _ in 0..64 {
            let name = super::name::Name::temp(prefix, &self.shown)?;
            let made = if directory {
                mkdirat(&dir, name.as_str(), Mode::from(0o700))
            } else {
                openat(
                    &dir,
                    name.as_str(),
                    OFlags::WRONLY
                        | OFlags::CREATE
                        | OFlags::EXCL
                        | OFlags::NOFOLLOW
                        | OFlags::CLOEXEC,
                    Mode::from(0o600),
                )
                .map(drop)
            };
            match made {
                Ok(()) => return Ok(self.path.join(&name)),
                Err(Errno::EXIST) => continue,
                Err(e) => return Err(failed(&self.shown, e.into())),
            }
        }
        Err(failed(
            &self.shown,
            std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "could not find an unused temp name",
            ),
        ))
    }
}

/// The entries of an open directory, `.` and `..` left out, each with its type
/// — asked for rather than guessed where the filesystem does not fill `d_type`.
#[cfg(unix)]
fn entries(
    dir: &std::os::fd::OwnedFd,
    shown: &str,
) -> Result<Vec<(OsString, rustix::fs::FileType)>, ProviderError> {
    use std::os::unix::ffi::OsStrExt;

    use rustix::fs::{AtFlags, FileType};
    let mut out = Vec::new();
    let listing = rustix::fs::Dir::read_from(dir).map_err(|e| errno(shown, e))?;
    for entry in listing {
        let entry = entry.map_err(|e| errno(shown, e))?;
        let name = entry.file_name();
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        let kind = match entry.file_type() {
            FileType::Unknown => {
                let stat = rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
                    .map_err(|e| errno(shown, e))?;
                FileType::from_raw_mode(stat.st_mode)
            }
            known => known,
        };
        out.push((
            std::ffi::OsStr::from_bytes(name.to_bytes()).to_os_string(),
            kind,
        ));
    }
    Ok(out)
}

/// One level of [`Anchored::walk`]. `depth` guards the stack, as `empty` does.
#[cfg(unix)]
fn walk(
    dir: &std::os::fd::OwnedFd,
    below: &Path,
    shown: &str,
    depth: u32,
    out: &mut Vec<(PathBuf, rustix::fs::FileType)>,
) -> Result<(), ProviderError> {
    use rustix::fs::{FileType, Mode, OFlags, openat};
    if depth > 256 {
        return Err(failed(
            shown,
            std::io::Error::other("directory tree is too deeply nested to walk"),
        ));
    }
    for (name, kind) in entries(dir, shown)? {
        let rel = below.join(&name);
        out.push((rel.clone(), kind));
        if kind == FileType::Directory {
            let child = openat(
                dir,
                name.as_os_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| errno(shown, e))?;
            walk(&child, &rel, shown, depth + 1, out)?;
        }
    }
    Ok(())
}

/// Removes everything beneath `dir`, unlinking links rather than following
/// them. Shared by [`Anchored::remove_tree`] and the pinned tree.
#[cfg(unix)]
pub(super) fn empty(
    dir: &std::os::fd::OwnedFd,
    shown: &str,
    depth: u32,
) -> Result<(), ProviderError> {
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat};

    if depth > 256 {
        return Err(failed(
            shown,
            std::io::Error::other("directory tree is too deeply nested to remove"),
        ));
    }
    let listing = rustix::fs::Dir::read_from(dir).map_err(|e| errno(shown, e))?;
    for entry in listing {
        let entry = entry.map_err(|e| errno(shown, e))?;
        let name = entry.file_name();
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        // `d_type` is not filled in on every filesystem, and a wrong guess
        // here would mean unlinking a directory as a file (or the reverse),
        // so `Unknown` asks rather than assumes.
        let kind = match entry.file_type() {
            FileType::Unknown => {
                let stat = rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
                    .map_err(|e| errno(shown, e))?;
                FileType::from_raw_mode(stat.st_mode)
            }
            known => known,
        };
        if kind == FileType::Directory {
            let child = openat(
                dir,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| errno(shown, e))?;
            empty(&child, shown, depth + 1)?;
            drop(child);
            rustix::fs::unlinkat(dir, name, AtFlags::REMOVEDIR).map_err(|e| errno(shown, e))?;
        } else {
            // A symlink is unlinked, never followed: `unlinkat` removes the
            // name, and the name is the link.
            rustix::fs::unlinkat(dir, name, AtFlags::empty()).map_err(|e| errno(shown, e))?;
        }
    }
    Ok(())
}

/// An errno from a walk beneath a pinned directory: a link where a file or
/// directory was expected is the refusal, anything else is the I/O error.
#[cfg(unix)]
pub(super) fn errno(shown: &str, err: rustix::io::Errno) -> ProviderError {
    match err {
        rustix::io::Errno::LOOP | rustix::io::Errno::MLINK => swapped(shown),
        other => failed(shown, other.into()),
    }
}

/// Windows: the same surface, by path.
///
/// D83 says Windows "keeps the old behaviour", and this is it — resolve, then
/// act on the name. Every method here reopens `parent/name` from the root, so
/// the window the Unix arm closes stays open: a directory swapped between the
/// check and the call redirects the operation, exactly as it did before the
/// jail learned to hold descriptors. That is not an oversight to fix here.
/// Windows has no `*at` family, and the equivalent — opening each component
/// with `FILE_FLAG_OPEN_REPARSE_POINT` and reopening children by handle — is a
/// different piece of work against a different API. It is written down in one
/// place so the weaker guarantee is a decision on the record rather than
/// something inferred from a missing function.
#[cfg(not(unix))]
impl Anchored {
    /// The name to act on. `parent` and `name` rejoin to the path `anchor`
    /// split, and nothing here resolves further than that.
    fn target(&self) -> PathBuf {
        self.parent.join(&self.name)
    }

    /// The directory a pinned tree acts beneath — by path, on this arm.
    pub fn dir_path(&self) -> PathBuf {
        self.target()
    }

    /// Opens the final name for writing, creating it if it is not there.
    pub fn create(&self, append: bool) -> Result<std::fs::File, ProviderError> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true);
        if append {
            options.append(true);
        } else {
            options.truncate(true);
        }
        options.open(self.target()).map_err(|e| self.io(e))
    }

    /// Opens the final name for reading.
    pub fn open(&self) -> Result<std::fs::File, ProviderError> {
        std::fs::File::open(self.target()).map_err(|e| self.io(e))
    }

    /// Opens the final name with exactly the access `mode` names.
    ///
    /// Windows carries the parent as a path (see the module note), so this is
    /// the same weaker, path-based open as every other method on this arm — the
    /// name is resolved again from the root and a swap keeps its window.
    pub fn open_mode(&self, mode: OpenMode) -> Result<std::fs::File, ProviderError> {
        if !(mode.read || mode.write || mode.append || mode.create || mode.create_new) {
            return Err(failed(
                &self.shown,
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "open requires at least one of read, write, append or create",
                ),
            ));
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(mode.read).write(mode.write);
        if mode.append {
            options.append(true);
        }
        if mode.truncate {
            options.truncate(true);
        }
        if mode.create_new {
            options.create_new(true);
        } else if mode.create {
            options.create(true);
        }
        options.open(self.target()).map_err(|e| self.io(e))
    }

    /// Opens it for writing **without** creating or truncating — what
    /// `truncate()` needs a handle for.
    fn open_write(&self) -> Result<std::fs::File, ProviderError> {
        std::fs::OpenOptions::new()
            .write(true)
            .open(self.target())
            .map_err(|e| self.io(e))
    }

    pub fn mkdir(&self) -> Result<(), ProviderError> {
        std::fs::create_dir(self.target()).map_err(|e| self.io(e))
    }

    /// Removes the name. `directory` picks between the two calls, which is a
    /// distinction the caller has already had to make.
    pub fn unlink(&self, directory: bool) -> Result<(), ProviderError> {
        let target = self.target();
        if directory {
            std::fs::remove_dir(target)
        } else {
            std::fs::remove_file(target)
        }
        .map_err(|e| self.io(e))
    }

    /// Reads the link stored at the name.
    pub fn read_link(&self) -> Result<PathBuf, ProviderError> {
        std::fs::read_link(self.target()).map_err(|e| self.io(e))
    }

    /// Renames into `destination`.
    pub fn rename_to(&self, destination: &Anchored) -> Result<(), ProviderError> {
        std::fs::rename(self.target(), destination.target()).map_err(|e| self.io(e))
    }

    /// Sets the length of the file at the name.
    pub fn truncate(&self, len: u64) -> Result<(), ProviderError> {
        let file = self.open_write()?;
        file.set_len(len).map_err(|e| self.io(e))
    }

    /// Whether the name is a directory, without following a link at it.
    pub fn is_dir(&self) -> Result<bool, ProviderError> {
        let meta = std::fs::symlink_metadata(self.target()).map_err(|e| self.io(e))?;
        Ok(meta.is_dir())
    }

    /// Metadata of the file at the name — following it, by path.
    pub fn stat(&self) -> Result<es_runtime_providers::FileStat, ProviderError> {
        let md = std::fs::metadata(self.target()).map_err(|e| self.io(e))?;
        Ok(es_runtime_providers::FileStat {
            size: md.len(),
            is_file: md.is_file(),
            is_dir: md.is_dir(),
            is_symlink: false,
            mtime_ms: md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64() * 1000.0),
        })
    }

    /// Metadata of the name itself, a link reported rather than followed.
    pub fn lstat(&self) -> Result<es_runtime_providers::FileStat, ProviderError> {
        let md = std::fs::symlink_metadata(self.target()).map_err(|e| self.io(e))?;
        Ok(es_runtime_providers::FileStat {
            size: md.len(),
            is_file: md.is_file(),
            is_dir: md.is_dir(),
            is_symlink: md.file_type().is_symlink(),
            mtime_ms: md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64() * 1000.0),
        })
    }

    /// The entries of the directory at the name, by path.
    pub fn list(&self) -> Result<Vec<es_runtime_providers::DirEntry>, ProviderError> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(self.target()).map_err(|e| self.io(e))? {
            let entry = entry.map_err(|e| self.io(e))?;
            let ft = entry.file_type().map_err(|e| self.io(e))?;
            out.push(es_runtime_providers::DirEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                is_file: ft.is_file(),
                is_dir: ft.is_dir(),
                is_symlink: ft.is_symlink(),
            });
        }
        Ok(out)
    }

    /// An exclusively created temp entry in the directory at the name.
    pub fn make_temp(&self, prefix: &str, directory: bool) -> Result<PathBuf, ProviderError> {
        for _ in 0..64 {
            let path = self
                .target()
                .join(super::name::Name::temp(prefix, &self.shown)?);
            let made = if directory {
                std::fs::create_dir(&path)
            } else {
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .map(drop)
            };
            match made {
                Ok(()) => return Ok(self.path.join(path.file_name().expect("a temp name"))),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(self.io(e)),
            }
        }
        Err(self.io(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not find an unused temp name",
        )))
    }

    /// Removes the name and everything under it.
    ///
    /// By path, where the Unix arm descends by descriptor: `remove_dir_all`
    /// resolves afresh at every level. It does refuse to recurse through a
    /// symlink — it unlinks the link — so the tree it walks stays the tree it
    /// opened, but a directory *replaced* mid-walk is followed.
    pub fn remove_tree(&self) -> Result<(), ProviderError> {
        std::fs::remove_dir_all(self.target()).map_err(|e| self.io(e))
    }

    fn io(&self, err: std::io::Error) -> ProviderError {
        failed(&self.shown, err)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A jail root, an "outside" directory to be redirected into, and the
    /// canonical path of a file inside the jail — the state every one of these
    /// starts from.
    fn scene(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("esrun-anchor-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("project");
        let outside = base.join("outside");
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let root = crate::path::canonicalize(&root).unwrap();
        let outside = crate::path::canonicalize(&outside).unwrap();
        (base, root, outside)
    }

    /// Replaces `data` with a symlink to somewhere outside the jail, keeping the
    /// real directory alongside — the swap, performed at the exact moment an
    /// attacker would want it.
    fn swap(root: &Path, outside: &Path) {
        std::fs::rename(root.join("data"), root.join("data.real")).unwrap();
        std::os::unix::fs::symlink(outside, root.join("data")).unwrap();
    }

    /// **The hole, demonstrated.** Resolving to a path and then writing to that
    /// path is two lookups of the same name, and the name can change in
    /// between. This is what every jailed write used to do.
    #[test]
    fn a_path_checked_and_then_used_writes_outside_the_jail() {
        let (base, root, outside) = scene("hole");
        let real = root.join("data/notes.txt");

        // The check: `data` is a real directory inside the jail. Whatever a
        // caller concludes here, it concludes about *this* directory.
        assert!(
            crate::path::canonicalize(root.join("data"))
                .unwrap()
                .starts_with(&root)
        );

        swap(&root, &outside);

        // The use: the kernel resolves the name a second time, and `data` is
        // now somewhere else.
        std::fs::write(&real, b"payload").unwrap();
        assert!(
            outside.join("notes.txt").exists(),
            "the swap has to actually work, or the test below proves nothing"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// The same swap, at the same moment, against a pinned parent: the bytes
    /// land in the directory that was checked, because a descriptor names an
    /// inode and there is no second lookup for the swap to catch.
    #[test]
    fn a_pinned_parent_writes_where_the_check_agreed() {
        let (base, root, outside) = scene("pinned");
        let real = root.join("data/notes.txt");
        let roots = vec![root.clone()];

        let anchored =
            anchor(&real, &roots, None, "data/notes.txt").expect("the path is inside the jail");

        swap(&root, &outside);

        use std::io::Write;
        let mut file = anchored
            .create(false)
            .expect("write into the pinned directory");
        file.write_all(b"payload").unwrap();
        drop(file);

        assert!(
            !outside.join("notes.txt").exists(),
            "the write followed the swapped name out of the jail"
        );
        assert_eq!(
            std::fs::read(root.join("data.real/notes.txt")).unwrap(),
            b"payload",
            "the write must land in the directory the check agreed to"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// A swap that happens *before* the walk is caught by the walk: every
    /// component below the root is opened `NOFOLLOW`, and a canonical path has
    /// no symlinks in it — so one that does has been tampered with.
    #[test]
    fn a_component_that_became_a_link_is_refused_rather_than_followed() {
        let (base, root, outside) = scene("walk");
        let real = root.join("data/notes.txt");
        let roots = vec![root.clone()];

        swap(&root, &outside);

        let refused = anchor(&real, &roots, None, "data/notes.txt")
            .expect_err("a swapped component must be refused");
        assert_eq!(refused.code(), Some(ErrorCode::JailEscape), "{refused}");
        // Named as the program wrote it — not the canonical path, and not the
        // directory the swap pointed at (D141).
        let message = refused.to_string();
        assert!(message.starts_with("data/notes.txt:"), "{message}");
        assert!(!message.contains(root.to_str().unwrap()), "{message}");
        assert!(!message.contains(outside.to_str().unwrap()), "{message}");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// And a link dropped at the **final** name is refused too. The walk cannot
    /// see that one — it never opens the last component — so the open does.
    #[test]
    fn a_link_at_the_last_component_is_refused() {
        let (base, root, outside) = scene("final");
        let real = root.join("data/notes.txt");
        let roots = vec![root.clone()];

        let anchored = anchor(&real, &roots, None, "data/notes.txt").expect("inside the jail");
        std::os::unix::fs::symlink(outside.join("notes.txt"), root.join("data/notes.txt")).unwrap();

        let refused = anchored
            .create(false)
            .expect_err("a link at the name must be refused");
        assert_eq!(refused.code(), Some(ErrorCode::JailEscape), "{refused}");
        assert!(!outside.join("notes.txt").exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// The ordinary case still works, which is worth a line of its own: a
    /// security fix that broke the feature would be a worse outcome.
    #[test]
    fn the_ordinary_path_still_reads_and_writes() {
        let (base, root, _outside) = scene("ordinary");
        let roots = vec![root.clone()];
        std::fs::write(root.join("data/there.txt"), b"hello").unwrap();

        let anchored =
            anchor(&root.join("data/there.txt"), &roots, None, "data/there.txt").unwrap();
        use std::io::Read;
        let mut text = String::new();
        anchored.open().unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "hello");
        assert!(!anchored.is_dir().unwrap());

        let dir = anchor(&root.join("data/made"), &roots, None, "data/made").unwrap();
        dir.mkdir().unwrap();
        assert!(root.join("data/made").is_dir());
        assert!(dir.is_dir().unwrap());
        dir.unlink(true).unwrap();
        assert!(!root.join("data/made").exists());

        let _ = std::fs::remove_dir_all(&base);
    }
}
