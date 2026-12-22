//! The embedded SQL engine behind `runtime:db`'s `sqlite:` scheme — an
//! [`EmbeddedDb`] over `turso_core` (DECISIONS.md D56).
//!
//! Two things make this more than a wrapper.
//!
//! **The engine gets a jailed VFS, not the filesystem.** `turso_core` opens
//! more files than it is given: a write-ahead log, a shared-memory index, and
//! whatever a future format adds beside them. Handing it the path and letting
//! it open the rest would put those files outside the root jail (D25) and the
//! `--allow-read`/`--allow-write` scopes (D38) — inside the directory, but
//! reached by a route nothing checked. So the engine's `IO` is
//! [`JailedVfs`], which resolves **every** open through the same
//! [`SystemFileSystem`](crate::SystemFileSystem) that backs `runtime:fs`. No filename has to be
//! guessed, because the engine has to ask. It does not merely *check* each
//! path and hand the engine the name: checking a path and then opening it are
//! two lookups a concurrent swap can come between, so on Unix the jail opens
//! the file itself, by descriptor, and the engine reopens that descriptor —
//! the file the check agreed to, not whatever the name resolves to now.
//!
//! **Rows leave as bytes.** [`fetch`](EmbeddedDb::fetch) encodes a run of rows
//! into one buffer in the layout `EmbeddedDb` documents — Postgres's `DataRow`
//! body — so the JS decoder written for the wire protocols is the decoder here
//! too. Nothing is marshaled per value, and a batch stops on a **byte** budget,
//! so a table of wide rows costs the same per fetch as a table of narrow ones.
//!
//! The engine's work is CPU and disk with no reactor of its own — `step()`
//! drives its own I/O to completion — so every call runs on
//! `tokio::task::spawn_blocking`, the same place the rest of this crate puts
//! work that would otherwise sit on the loop. It runs there with a large stack
//! and a guard on it, because the engine recurses (D292, `db_stack`).

use std::collections::HashMap;
use std::num::NonZero;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use es_runtime_common::ErrorCode;
use es_runtime_providers::{
    BoxFuture, DbColumn, DbParams, DbResult, DbValue, EmbeddedDb, EmbeddedDbOptions, ExecuteResult,
    ProviderError, RowBatch,
};
#[cfg(unix)]
use turso_core::CompletionError;
use turso_core::schema::{BTreeTable, Schema};
use turso_core::types::Text;
use turso_core::{
    Clock, Completion, Connection, Database, DatabaseOpts, Dialect, EncryptionKey, EncryptionOpts,
    File, Func, IO, LimboError, MemoryIO, MonotonicInstant, NonNan, Numeric, OpenFlags,
    OpenOptions, PlatformIO, SqliteDialect, Statement, StepResult, TempStore, Value as TursoValue,
    WallClockInstant,
};
use turso_parser::ast::{
    Cmd, CreateTableBody, Expr, Literal, Name, PragmaBody, QualifiedName, Stmt, TriggerCmd, Update,
};

use crate::db_stack::{self, Nesting};
use crate::jail::Jail;
#[cfg(unix)]
use crate::jail::OpenMode;
use crate::path_allowlist::Access;

/// The per-value type tags of the row encoding (see [`EmbeddedDb`]). Carried
/// because SQLite declares types on columns and stores them on values: a column
/// declared `INTEGER` may hand back text in one row and null in the next, so
/// the column descriptor cannot answer what a given value is.
const TAG_INTEGER: u8 = 1;
const TAG_REAL: u8 = 2;
const TAG_TEXT: u8 = 3;
const TAG_BLOB: u8 = 4;

/// A `turso_core` [`IO`] whose every path goes through the runtime's filesystem
/// jail before the real backend sees it.
///
/// Everything except opening and removing is delegated untouched: the platform
/// backend's completion model, its WAL coordination, and its syscalls are what
/// make the engine correct, and reimplementing any of it here would be a way to
/// get it wrong. What is *not* delegated is the choice of which file — that is
/// the entire reason this type exists.
struct JailedVfs {
    inner: PlatformIO,
    fs: Arc<Jail>,
    /// Which half of the filesystem grant an open is judged against. A
    /// read-only database resolves under the read roots and a writable one
    /// under the write roots, so `--allow-read=./data` alone opens a database
    /// for reading and refuses to open it for writing — the same split
    /// `runtime:fs` applies to a file.
    access: Access,
}

impl JailedVfs {
    /// Resolves `path` to the absolute path the jail admits, without opening
    /// anything. Used where the platform can only be handed a path; Unix opens
    /// by descriptor instead (see [`open_file`](JailedVfs::open_file)).
    #[cfg(not(unix))]
    fn resolve(&self, path: &str, access: Access) -> turso_core::Result<String> {
        let real = self
            .fs
            .jailed(path, access)
            .map_err(|e| LimboError::InvalidArgument(provider_message(&e)))?;
        real.to_str()
            .map(str::to_string)
            .ok_or_else(|| LimboError::InvalidArgument(format!("path is not UTF-8: {path}")))
    }

    /// The access [`PlatformIO::open_file`] opens a file with, as an
    /// [`OpenMode`] so the **jail** can perform that open instead: it always
    /// reads, and writes (and creates) unless the engine asked for read-only.
    #[cfg(unix)]
    fn open_mode(flags: OpenFlags) -> OpenMode {
        let writable = !flags.contains(OpenFlags::ReadOnly);
        OpenMode {
            read: true,
            write: writable,
            append: false,
            truncate: false,
            create: writable && flags.contains(OpenFlags::Create),
            create_new: false,
        }
    }
}

/// Held while a database is opened (see [`SystemEmbeddedDb`]'s `open`).
static OPENING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The engine's file, with the jail's anchoring descriptor for the same file
/// held beside it (see [`JailedVfs::open_file`]). Fields drop in order: the
/// engine's file first, then the anchor, so neither close can strip a lock
/// the other still relies on.
///
/// Every method delegates, defaulted ones included: the platform file
/// overrides the shared-WAL methods, and a wrapper that let the trait's
/// defaults answer would quietly turn WAL coordination off.
#[cfg(unix)]
struct AnchoredFile {
    inner: Arc<dyn File>,
    _anchor: std::fs::File,
}

#[cfg(unix)]
impl File for AnchoredFile {
    fn lock_file(&self, exclusive: bool) -> turso_core::Result<()> {
        self.inner.lock_file(exclusive)
    }
    fn unlock_file(&self) -> turso_core::Result<()> {
        self.inner.unlock_file()
    }
    fn pread(&self, pos: u64, c: Completion) -> turso_core::Result<Completion> {
        self.inner.pread(pos, c)
    }
    fn pwrite(
        &self,
        pos: u64,
        buffer: Arc<turso_core::Buffer>,
        c: Completion,
    ) -> turso_core::Result<Completion> {
        self.inner.pwrite(pos, buffer, c)
    }
    fn sync(
        &self,
        c: Completion,
        sync_type: turso_core::io::FileSyncType,
    ) -> turso_core::Result<Completion> {
        self.inner.sync(c, sync_type)
    }
    fn pwritev(
        &self,
        pos: u64,
        buffers: Vec<Arc<turso_core::Buffer>>,
        c: Completion,
    ) -> turso_core::Result<Completion> {
        self.inner.pwritev(pos, buffers, c)
    }
    fn size(&self) -> turso_core::Result<u64> {
        self.inner.size()
    }
    fn truncate(&self, len: u64, c: Completion) -> turso_core::Result<Completion> {
        self.inner.truncate(len, c)
    }
    fn has_hole(&self, pos: usize, len: usize) -> turso_core::Result<bool> {
        self.inner.has_hole(pos, len)
    }
    fn punch_hole(&self, pos: usize, len: usize) -> turso_core::Result<()> {
        self.inner.punch_hole(pos, len)
    }
    fn shared_wal_lock_byte(
        &self,
        offset: u64,
        exclusive: bool,
        kind: turso_core::io::SharedWalLockKind,
    ) -> turso_core::Result<()> {
        self.inner.shared_wal_lock_byte(offset, exclusive, kind)
    }
    fn shared_wal_try_lock_byte(
        &self,
        offset: u64,
        exclusive: bool,
        kind: turso_core::io::SharedWalLockKind,
    ) -> turso_core::Result<bool> {
        self.inner.shared_wal_try_lock_byte(offset, exclusive, kind)
    }
    fn shared_wal_probe_exclusive_byte(
        &self,
        offset: u64,
        kind: turso_core::io::SharedWalLockKind,
    ) -> turso_core::Result<bool> {
        self.inner.shared_wal_probe_exclusive_byte(offset, kind)
    }
    fn shared_wal_probe_exclusive_while_shared_byte(
        &self,
        offset: u64,
        kind: turso_core::io::SharedWalLockKind,
    ) -> turso_core::Result<bool> {
        self.inner
            .shared_wal_probe_exclusive_while_shared_byte(offset, kind)
    }
    fn shared_wal_unlock_byte(
        &self,
        offset: u64,
        kind: turso_core::io::SharedWalLockKind,
    ) -> turso_core::Result<()> {
        self.inner.shared_wal_unlock_byte(offset, kind)
    }
    fn shared_wal_set_len(&self, len: u64) -> turso_core::Result<()> {
        self.inner.shared_wal_set_len(len)
    }
    fn shared_wal_map(
        &self,
        offset: u64,
        len: usize,
    ) -> turso_core::Result<Box<dyn turso_core::io::SharedWalMappedRegion>> {
        self.inner.shared_wal_map(offset, len)
    }
}

/// Where an open descriptor can be named by number rather than by a path the
/// filesystem would resolve afresh. Linux exposes `/proc/self/fd` and the BSDs,
/// macOS included, `/dev/fd`; either names the file the descriptor already
/// refers to, which no directory swap can redirect.
#[cfg(unix)]
fn fd_dir() -> &'static str {
    if std::path::Path::new("/proc/self/fd").is_dir() {
        "/proc/self/fd"
    } else {
        "/dev/fd"
    }
}

impl Clock for JailedVfs {
    fn current_time_monotonic(&self) -> MonotonicInstant {
        self.inner.current_time_monotonic()
    }

    fn current_time_wall_clock(&self) -> WallClockInstant {
        self.inner.current_time_wall_clock()
    }
}

impl IO for JailedVfs {
    fn open_file(
        &self,
        path: &str,
        flags: OpenFlags,
        direct: bool,
    ) -> turso_core::Result<Arc<dyn File>> {
        // Resolve **and open** here, pinned to the directory that was checked.
        // Resolving and then handing the engine the *name* is a check and a use
        // the filesystem can change between: a directory swapped for a symlink
        // in that window points the engine at a file outside the jail, which it
        // then reads and writes. `fd_dir()` names the descriptor just opened
        // instead of a path, and no swap can redirect it — the engine reopens
        // the very file the jail agreed to. (On the platforms this crate
        // already treats as path-based for the jail, it stays path-based here
        // too; see `crate::anchor`.)
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let file = self
                .fs
                .open_anchored(path, self.access, Self::open_mode(flags))
                .map_err(|e| engine_io_error(&e, "open"))?;
            let via = format!("{}/{fd}", fd_dir(), fd = file.as_raw_fd());
            let opened = self.inner.open_file(&via, flags, direct)?;
            // The anchor stays open for exactly as long as the engine's file.
            // POSIX releases every `fcntl` lock a process holds on a file when
            // the process closes *any* descriptor for it, and the engine locks
            // through `fcntl`: its exclusive lock on the database, and — on
            // every Unix but Linux, which has per-descriptor OFD locks — the
            // byte locks that coordinate a shared WAL between connections.
            // Closing the anchor here dropped them all, for every connection
            // to that file in the process: a second process could open the
            // database, and on macOS connections lost track of each other's
            // WAL. Closed together with the engine's file, it releases nothing
            // the engine was not releasing anyway.
            Ok(Arc::new(AnchoredFile {
                inner: opened,
                _anchor: file,
            }))
        }
        #[cfg(not(unix))]
        {
            let real = self.resolve(path, self.access)?;
            self.inner.open_file(&real, flags, direct)
        }
    }

    fn remove_file(&self, path: &str) -> turso_core::Result<()> {
        // Removal is a mutation whatever the database was opened as, so it is
        // judged against the write scope even on a read-only connection —
        // which then simply cannot reach it. Anchored like `open_file`, so a
        // swap cannot turn it into a removal somewhere the jail allowed.
        #[cfg(unix)]
        {
            self.fs
                .remove_anchored(path, Access::Write, false)
                .map_err(|e| engine_io_error(&e, "remove_file"))
        }
        #[cfg(not(unix))]
        {
            let real = self.resolve(path, Access::Write)?;
            self.inner.remove_file(&real)
        }
    }

    fn supports_shared_wal_coordination(&self) -> bool {
        self.inner.supports_shared_wal_coordination()
    }

    fn step(&self) -> turso_core::Result<()> {
        self.inner.step()
    }

    fn cancel(&self, c: &[Completion]) -> turso_core::Result<()> {
        self.inner.cancel(c)
    }

    fn drain_completions(&self, completions: &[Completion]) -> turso_core::Result<()> {
        self.inner.drain_completions(completions)
    }

    fn wait_for_completion(&self, c: Completion) -> turso_core::Result<()> {
        self.inner.wait_for_completion(c)
    }
}

/// One open database: the connection, and the VFS and handle keeping it alive.
struct ConnEntry {
    conn: Arc<Connection>,
    /// Statements this connection has already prepared, ready to run again.
    statements: Mutex<StatementCache>,
    /// How deep the schema's views, triggers and cascades go.
    nesting: Mutex<Nesting>,
    _db: Arc<Database>,
    _io: Arc<dyn IO>,
}

impl ConnEntry {
    fn new(conn: Arc<Connection>, db: Arc<Database>, io: Arc<dyn IO>) -> Self {
        db_stack::guard(&conn);
        Self {
            conn,
            statements: Mutex::new(StatementCache::default()),
            nesting: Mutex::new(Nesting::default()),
            _db: db,
            _io: io,
        }
    }

    /// A statement for `sql` with `params` bound: the cached one if this
    /// connection has run the text before, otherwise a fresh prepare.
    ///
    /// Named parameters are resolved by the engine rather than by rewriting the
    /// SQL a layer up: the statement already knows where its names are, and
    /// finding them anywhere else would mean parsing SQL twice.
    ///
    /// Returned with the text it was prepared from, which is what
    /// [`recycle`](Self::recycle) keeps it under.
    fn prepare(
        &self,
        mut sql: String,
        params: DbParams,
    ) -> Result<(Statement, String), ProviderError> {
        let cached = self.statements.lock().unwrap().take(&sql);
        let mut stmt = match cached {
            Some(stmt) => {
                // The engine compiles it again if the schema has changed.
                let mut nesting = self.nesting.lock().unwrap();
                if !nesting.is_current(&self.conn) {
                    nesting.check(&self.conn, &sql)?;
                }
                stmt
            }
            None => {
                check_one_statement(&sql)?;
                self.check_nesting(&sql)?;
                if let Some(found) = self.foreign_key_check(&sql)? {
                    sql = FOREIGN_KEY_CHECK_ROWS.to_string();
                    let mut stmt = self.conn.prepare(&sql).map_err(engine_error)?;
                    stmt.bind_at(NonZero::<usize>::MIN, TursoValue::build_text(found))
                        .map_err(engine_error)?;
                    return Ok((stmt, sql));
                }
                self.conn.prepare(&sql).map_err(engine_error)?
            }
        };
        bind(&mut stmt, params)?;
        Ok((stmt, sql))
    }

    /// Refuses the first statement of `sql` if it nests too deeply (D292).
    fn check_nesting(&self, sql: &str) -> Result<(), ProviderError> {
        let mut nesting = self.nesting.lock().unwrap();
        if nesting.is_flat(&self.conn, sql) {
            return Ok(());
        }
        // What the parser cannot read is the engine's to report.
        let Ok((Some(Cmd::Stmt(stmt) | Cmd::Explain(stmt)), end)) = EsrunSqlite.parse(sql) else {
            return Ok(());
        };
        let text = sql.get(..end).unwrap_or(sql);
        let temporary = |flag: bool, name: &QualifiedName| {
            flag || name
                .db_name
                .as_ref()
                .is_some_and(|db| db.as_str().eq_ignore_ascii_case("temp"))
        };
        // Naming one to drop it does not expand it, and is the way out of a
        // schema that is already too deep.
        if matches!(stmt, Stmt::DropView { .. } | Stmt::DropTrigger { .. }) {
            return Ok(());
        }
        nesting.check(&self.conn, text)?;
        match &stmt {
            Stmt::CreateView {
                temporary: flag,
                view_name,
                ..
            } if temporary(*flag, view_name) => {
                nesting.add_temporary(view_name.name.as_str(), None, text);
            }
            Stmt::CreateTrigger {
                temporary: flag,
                trigger_name,
                tbl_name,
                ..
            } if temporary(*flag, trigger_name) => {
                nesting.add_temporary(
                    trigger_name.name.as_str(),
                    Some(tbl_name.name.as_str()),
                    text,
                );
            }
            _ => {}
        }
        Ok(())
    }

    /// What `PRAGMA foreign_key_check` finds, as the JSON
    /// [`FOREIGN_KEY_CHECK_ROWS`] reads (D291).
    ///
    /// The engine does not have the pragma, and ignores one it does not have as
    /// SQLite does: a check that found nothing, whatever the tables held. Each
    /// foreign key is a `SELECT` of the rows whose key is set and has no parent.
    /// One at a time: joined into one statement, the keys of a large schema
    /// overflow the engine's stack. `None` for any other statement.
    fn foreign_key_check(&self, sql: &str) -> Result<Option<String>, ProviderError> {
        const NAME: &[u8] = b"foreign_key_check";
        if !sql
            .as_bytes()
            .windows(NAME.len())
            .any(|w| w.eq_ignore_ascii_case(NAME))
        {
            return Ok(None);
        }
        let Some(Ok(Cmd::Stmt(Stmt::Pragma { name, body }))) =
            turso_parser::parser::Parser::new(sql.as_bytes()).next()
        else {
            return Ok(None);
        };
        if !name.name.as_str().as_bytes().eq_ignore_ascii_case(NAME) {
            return Ok(None);
        }
        let schema = name
            .db_name
            .as_ref()
            .map(|db| format!("{}.", quoted(db.as_str())))
            .unwrap_or_default();
        let only = match body {
            None => None,
            Some(PragmaBody::Equals(value) | PragmaBody::Call(value)) => match *value {
                Expr::Name(name) => Some(name.as_str().to_string()),
                Expr::Literal(Literal::Keyword(word)) => Some(word),
                _ => {
                    return Err(other("PRAGMA foreign_key_check takes the name of a table"));
                }
            },
        };

        let mut found = Vec::new();
        let tables = self.rows(&format!(
            "SELECT name FROM {schema}sqlite_schema WHERE type = 'table' ORDER BY rowid"
        ))?;
        for table in tables.iter().map(|row| text(&row[0])) {
            if only
                .as_ref()
                .is_some_and(|only| !only.eq_ignore_ascii_case(&table))
            {
                continue;
            }
            // id, seq, table, from, to, …: a row for each column of each key.
            let mut keys: Vec<ForeignKey> = Vec::new();
            for row in self.rows(&format!(
                "PRAGMA {schema}foreign_key_list({})",
                quoted(&table)
            ))? {
                let (id, parent) = (text(&row[0]), text(&row[2]));
                let columns = (text(&row[3]), text(&row[4]));
                match keys.last_mut() {
                    Some(key) if key.id == id => key.pairs.push(columns),
                    _ => keys.push(ForeignKey {
                        id,
                        parent,
                        pairs: vec![columns],
                    }),
                }
            }
            if keys.is_empty() {
                continue;
            }
            let rowid = if self.without_rowid(&schema, &table)? {
                "NULL"
            } else {
                "c.rowid"
            };
            for ForeignKey {
                id,
                parent,
                mut pairs,
            } in keys
            {
                let mut key = Vec::new();
                let mut exists = false;
                // cid, name, type, notnull, dflt_value, pk
                for row in self.rows(&format!("PRAGMA {schema}table_info({})", quoted(&parent)))? {
                    exists = true;
                    if let Ok(at @ 1..) = text(&row[5]).parse::<usize>() {
                        key.push((at, text(&row[1])));
                    }
                }
                // `REFERENCES parent`, without columns, means its primary key.
                if exists && pairs.iter().any(|(_, to)| to.is_empty()) {
                    key.sort();
                    if key.len() != pairs.len() {
                        return Err(other(&format!(
                            "foreign key mismatch - {} referencing {}",
                            quoted(&table),
                            quoted(&parent)
                        )));
                    }
                    for ((_, to), (_, name)) in pairs.iter_mut().zip(key) {
                        *to = name;
                    }
                }
                let set = pairs
                    .iter()
                    .map(|(from, _)| format!("c.{} IS NOT NULL", quoted(from)))
                    .collect::<Vec<_>>()
                    .join(" AND ");
                // The parent's column on the left: its collation is the one a
                // foreign key compares by. A parent that does not exist has no
                // rows to find.
                let orphaned = if exists {
                    let equal = pairs
                        .iter()
                        .map(|(from, to)| format!("p.{} = c.{}", quoted(to), quoted(from)))
                        .collect::<Vec<_>>()
                        .join(" AND ");
                    format!(
                        " AND NOT EXISTS (SELECT 1 FROM {schema}{} AS p WHERE {equal})",
                        quoted(&parent)
                    )
                } else {
                    String::new()
                };
                for row in self.rows(&format!(
                    "SELECT {rowid} FROM {schema}{} AS c WHERE {set}{orphaned}",
                    quoted(&table)
                ))? {
                    let rowid = match &row[0] {
                        TursoValue::Null => "null".to_string(),
                        value => value.to_string(),
                    };
                    found.push(format!(
                        "[{},{rowid},{},{id}]",
                        serde_json::Value::from(table.as_str()),
                        serde_json::Value::from(parent.as_str()),
                    ));
                }
            }
        }
        Ok(Some(format!("[{}]", found.join(","))))
    }

    fn without_rowid(&self, schema: &str, table: &str) -> Result<bool, ProviderError> {
        // schema, name, type, ncol, wr, strict
        let rows = self.rows(&format!("PRAGMA {schema}table_list({})", quoted(table)))?;
        Ok(rows.first().is_some_and(|row| text(&row[4]) == "1"))
    }

    /// Every row of one of our own short queries.
    fn rows(&self, sql: &str) -> Result<Vec<Vec<TursoValue>>, ProviderError> {
        let mut stmt = self.conn.prepare(sql).map_err(engine_error)?;
        let mut rows = Vec::new();
        loop {
            match stmt.step().map_err(engine_error)? {
                StepResult::Row => {
                    let row = stmt
                        .row()
                        .ok_or_else(|| other("the engine reported a row and had none"))?;
                    rows.push(row.get_values().cloned().collect());
                }
                StepResult::Done => return Ok(rows),
                StepResult::Busy => return Err(busy()),
                StepResult::Interrupt => {
                    return Err(coded(ErrorCode::Cancelled, "the query was interrupted"));
                }
                StepResult::IO | StepResult::Yield => continue,
                StepResult::Sleep { duration } => wait_as_asked(duration),
            }
        }
    }

    /// Hands a statement that ran to the end back for the next caller.
    ///
    /// Only a statement that finished cleanly comes back: one that failed or
    /// was interrupted is dropped, so whatever state the failure left it in
    /// cannot surface in someone else's query.
    fn recycle(&self, sql: String, mut stmt: Statement) {
        if stmt.reset().is_err() {
            return;
        }
        // Bindings outlive a reset, and a caller who passes fewer parameters
        // than the last one must see NULL there, not the last caller's value.
        stmt.clear_bindings();
        self.statements.lock().unwrap().put(sql, stmt);
    }
}

fn text(value: &TursoValue) -> String {
    match value {
        TursoValue::Null => String::new(),
        value => value.to_string(),
    }
}

/// A foreign key, as `PRAGMA foreign_key_list` describes it.
struct ForeignKey {
    id: String,
    parent: String,
    /// The child's column and the parent's, which is empty when not written.
    pairs: Vec<(String, String)>,
}

/// A name as an SQL identifier.
fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The rows of `PRAGMA foreign_key_check`, from what
/// [`ConnEntry::foreign_key_check`] found.
const FOREIGN_KEY_CHECK_ROWS: &str = r#"SELECT value ->> 0 AS "table", value ->> 1 AS "rowid", value ->> 2 AS "parent", value ->> 3 AS "fkid" FROM json_each(?1)"#;

/// Prepared statements by their text, least recently used evicted first.
///
/// Preparing is most of what a small statement costs — the engine parses and
/// plans the SQL on every call, and that grows with the text, while running an
/// already-prepared one is a reset and a step. So a connection keeps what it
/// has prepared, as every SQLite driver does. The engine re-prepares a cached
/// statement itself if the schema has changed under it, so a migration does not
/// make the cache wrong, only a little slower once.
///
/// A statement is *taken* out while it runs and put back when it finishes, so
/// two open result sets over the same text each get their own, and nothing is
/// shared between threads mid-step.
#[derive(Default)]
struct StatementCache {
    entries: HashMap<String, (u64, Statement)>,
    clock: u64,
}

impl StatementCache {
    /// Enough for every statement a typical program repeats, and bounded so a
    /// program that builds SQL by string holds at most this many plans.
    const LIMIT: usize = 128;

    fn take(&mut self, sql: &str) -> Option<Statement> {
        self.entries.remove(sql).map(|(_, stmt)| stmt)
    }

    fn put(&mut self, sql: String, stmt: Statement) {
        if self.entries.len() >= Self::LIMIT && !self.entries.contains_key(&sql) {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(sql, _)| sql.clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.clock += 1;
        self.entries.insert(sql, (self.clock, stmt));
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

/// One open result set, positioned but not yet read.
struct CursorEntry {
    stmt: Statement,
    /// Set once the statement reports `Done`, so a fetch after exhaustion
    /// answers "no more rows" instead of stepping a finished program.
    done: bool,
    /// Set when a fetch failed, so the statement is dropped rather than cached.
    failed: bool,
    /// Where the statement goes back to when the result set is closed.
    sql: String,
    conn: Arc<ConnEntry>,
}

/// An [`EmbeddedDb`] over `turso_core`, jailed to the filesystem provider it is
/// built with.
pub struct SystemEmbeddedDb {
    fs: Arc<Jail>,
    conns: Arc<Mutex<HashMap<u64, Arc<ConnEntry>>>>,
    cursors: Arc<Mutex<HashMap<u64, Arc<Mutex<CursorEntry>>>>>,
    next_id: Arc<AtomicU64>,
}

impl SystemEmbeddedDb {
    /// Builds an engine that resolves every path through `fs`.
    ///
    /// Taking the *same* [`SystemFileSystem`] the runtime gave `runtime:fs`, rather
    /// than a root of its own, is what makes `--allow-read` and `--allow-write`
    /// mean the same thing for a database as for a file. A second jail
    /// configured separately would be a second policy to keep in step.
    pub fn new(fs: Arc<Jail>) -> Self {
        Self {
            fs,
            conns: Arc::new(Mutex::new(HashMap::new())),
            cursors: Arc::new(Mutex::new(HashMap::new())),
            next_id: Arc::new(AtomicU64::new(1)),
        }
    }

    fn id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn conn(&self, id: u64) -> Result<Arc<ConnEntry>, ProviderError> {
        self.conns
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| coded(ErrorCode::NotFound, "the database connection is closed"))
    }

    fn cursor(&self, id: u64) -> Result<Arc<Mutex<CursorEntry>>, ProviderError> {
        self.cursors
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| coded(ErrorCode::NotFound, "the cursor is closed"))
    }
}

impl EmbeddedDb for SystemEmbeddedDb {
    fn open(&self, path: String, opts: EmbeddedDbOptions) -> BoxFuture<Result<u64, ProviderError>> {
        let fs = self.fs.clone();
        let conns = self.conns.clone();
        let id = self.id();
        Box::pin(async move {
            let entry = blocking(move || {
                if opts.in_memory {
                    return open_in_memory(&opts);
                }
                let access = if opts.read_only {
                    Access::Read
                } else {
                    Access::Write
                };
                // Resolved here as well as inside the VFS, because the engine
                // does not put every path through its own `IO`: it stats the
                // database's filesystem directly to decide how to coordinate a
                // shared WAL. A relative path would be resolved against the
                // process's working directory for that one call — which is not
                // where the jail put it. Handing over an absolute path makes
                // the two agree, and the VFS still authorizes every open,
                // including the ones nobody named.
                let resolved = fs.jailed(&path, access)?;
                let path = resolved
                    .to_str()
                    .ok_or_else(|| other("the database path is not UTF-8"))?
                    .to_string();
                let io: Arc<dyn IO> = Arc::new(JailedVfs {
                    inner: PlatformIO {},
                    fs,
                    access,
                });
                let flags = if opts.read_only {
                    OpenFlags::ReadOnly
                } else {
                    OpenFlags::Create
                };
                let key = opts.hex_key.clone();
                let encryption = opts.hex_key.map(|hexkey| EncryptionOpts {
                    // The cipher is the caller's when given and a 256-bit AEAD
                    // otherwise. Defaulting rather than requiring it keeps the
                    // guest API `{ key }`, which is the whole option most
                    // callers want.
                    cipher: opts.cipher.unwrap_or_else(|| "aes256gcm".to_string()),
                    hexkey,
                });
                let mut open = OpenOptions::new(Arc::new(EsrunSqlite)).flags(flags);
                if let Some(encryption) = encryption {
                    // The engine refuses an encrypted open unless the feature
                    // is switched on for the database as well as configured on
                    // it — upstream still calls encryption experimental, and
                    // says so through this flag. Turning it on exactly when a
                    // key was given keeps the guest API `{ key }` rather than
                    // `{ key, andAlsoMeanIt: true }`.
                    open = open
                        .encryption(encryption)
                        .db_opts(DatabaseOpts::default().with_encryption(true));
                }
                // One open at a time in this process, and a new database is
                // given its first page before the lock is released. The engine
                // shares one database per file between connections only once
                // the file exists, and connections that race to make the first
                // write to an empty one each try to create page 1 — which it
                // asserts against, panicking the task. Opening is rare and
                // short; serializing it is what lets every later connection
                // find a database that is already whole.
                let _opening = OPENING.lock().unwrap_or_else(|e| e.into_inner());
                let db = Database::open(io.clone(), &path, open).map_err(engine_error)?;
                // The key is given twice on purpose. `OpenOptions::encryption`
                // tells the *database* which cipher its pages use; the
                // connection needs the key itself, because the pager that
                // writes a page lives there. Opening with only the first
                // succeeds and then writes plaintext pages into a database
                // marked encrypted — which fails on the next open, not this
                // one, with a decryption error for page 1.
                let conn = match &key {
                    Some(key) => db
                        .connect_with_encryption(Some(
                            EncryptionKey::from_hex_string(key).map_err(engine_error)?,
                        ))
                        .map_err(engine_error)?,
                    None => db.connect().map_err(engine_error)?,
                };
                confine_temp_storage(&conn);
                if !opts.read_only && !conn.is_db_initialized() {
                    // A write that changes nothing visible: the header's
                    // user version is already 0. It makes the engine create
                    // page 1 now, while no other connection can be writing.
                    conn.execute("PRAGMA user_version = 0")
                        .map_err(engine_error)?;
                }
                Ok(ConnEntry::new(conn, db, io))
            })
            .await?;
            conns.lock().unwrap().insert(id, Arc::new(entry));
            Ok(id)
        })
    }

    fn query(
        &self,
        db: u64,
        sql: String,
        params: DbParams,
        max_bytes: usize,
    ) -> BoxFuture<Result<DbResult, ProviderError>> {
        let entry = self.conn(db);
        let cursors = self.cursors.clone();
        let id = self.id();
        Box::pin(async move {
            let entry = entry?;
            let (columns, cursor, first) = blocking(move || {
                let (stmt, sql) = entry.prepare(sql, params)?;
                let mut cursor = CursorEntry {
                    stmt,
                    done: false,
                    failed: false,
                    sql,
                    conn: entry,
                };
                // Read the first batch here rather than making the caller ask
                // for it. A query that fits in one batch is then finished
                // before it returns, and costs one crossing instead of three.
                let first = fill_batch(&mut cursor, max_bytes)?;
                // The shape is read *after* the first step, not before: a
                // cached statement whose schema changed is re-prepared by the
                // engine inside that step, and until then it still describes
                // the old columns — `SELECT *` would name one set of columns
                // and carry another.
                let stmt = &cursor.stmt;
                let columns = (0..stmt.num_columns())
                    .map(|i| DbColumn {
                        name: stmt.get_column_name(i).into_owned(),
                        // Left unset rather than guessed: the engine reports a
                        // column's declared type only where the schema has
                        // one, and a synthetic column (an expression, a
                        // function) has none to report.
                        decl_type: None,
                    })
                    .collect::<Vec<_>>();
                Ok((columns, cursor, first))
            })
            .await?;
            if cursor.done {
                // Nothing left to read, so nothing to hand out: no cursor id
                // means no fetch and no close, and no way to leak either.
                let CursorEntry {
                    stmt, sql, conn, ..
                } = cursor;
                conn.recycle(sql, stmt);
                return Ok(DbResult {
                    cursor: None,
                    columns,
                    first,
                });
            }
            cursors
                .lock()
                .unwrap()
                .insert(id, Arc::new(Mutex::new(cursor)));
            Ok(DbResult {
                cursor: Some(id),
                columns,
                first,
            })
        })
    }

    fn fetch(&self, cursor: u64, max_bytes: usize) -> BoxFuture<Result<RowBatch, ProviderError>> {
        let entry = self.cursor(cursor);
        Box::pin(async move {
            let entry = entry?;
            blocking(move || {
                let mut cursor = entry.lock().unwrap();
                let batch = fill_batch(&mut cursor, max_bytes);
                cursor.failed |= batch.is_err();
                batch
            })
            .await
        })
    }

    fn close_cursor(&self, cursor: u64) -> BoxFuture<Result<(), ProviderError>> {
        let removed = self.cursors.lock().unwrap().remove(&cursor);
        Box::pin(async move {
            // Idempotent: a cursor abandoned before exhaustion is ordinary, and
            // so is closing one twice.
            if let Some(entry) = removed {
                blocking(move || {
                    // Sole owner once it is out of the map; a fetch still in
                    // flight holds the other reference, and then the statement
                    // is simply dropped with it rather than recycled.
                    match Arc::try_unwrap(entry) {
                        Ok(cursor) => {
                            let cursor = cursor.into_inner().unwrap();
                            if cursor.failed {
                                return Ok(());
                            }
                            cursor.conn.recycle(cursor.sql, cursor.stmt);
                        }
                        Err(entry) => {
                            let _ = entry.lock().unwrap().stmt.reset();
                        }
                    }
                    Ok(())
                })
                .await?;
            }
            Ok(())
        })
    }

    fn execute(
        &self,
        db: u64,
        sql: String,
        params: DbParams,
    ) -> BoxFuture<Result<ExecuteResult, ProviderError>> {
        let entry = self.conn(db);
        Box::pin(async move {
            let entry = entry?;
            blocking(move || {
                let (mut stmt, sql) = entry.prepare(sql, params)?;
                run_to_completion(&mut stmt)?;
                entry.recycle(sql, stmt);
                Ok(ExecuteResult {
                    changes: entry.conn.changes().max(0) as u64,
                    last_insert_rowid: match entry.conn.last_insert_rowid() {
                        0 => None,
                        id => Some(id),
                    },
                })
            })
            .await
        })
    }

    fn execute_many(
        &self,
        db: u64,
        sql: String,
        params: Vec<DbParams>,
    ) -> BoxFuture<Result<ExecuteResult, ProviderError>> {
        let entry = self.conn(db);
        Box::pin(async move {
            let entry = entry?;
            blocking(move || {
                let mut changes = 0u64;
                // Prepared once, reset between sets. Preparing per set would
                // put the parser back on the hot path this exists to clear.
                let (mut stmt, sql) = entry.prepare(sql, DbParams::default())?;
                for set in params {
                    stmt.reset().map_err(engine_error)?;
                    stmt.clear_bindings();
                    bind(&mut stmt, set)?;
                    run_to_completion(&mut stmt)?;
                    changes += entry.conn.changes().max(0) as u64;
                }
                entry.recycle(sql, stmt);
                Ok(ExecuteResult {
                    changes,
                    last_insert_rowid: match entry.conn.last_insert_rowid() {
                        0 => None,
                        id => Some(id),
                    },
                })
            })
            .await
        })
    }

    fn execute_script(
        &self,
        db: u64,
        sql: String,
    ) -> BoxFuture<Result<Vec<ExecuteResult>, ProviderError>> {
        let entry = self.conn(db);
        Box::pin(async move {
            let entry = entry?;
            blocking(move || {
                // The whole script before any of it runs.
                check_statements(&sql)?;
                let mut results = Vec::new();
                let mut rest = sql.as_str();
                loop {
                    // One at a time: a statement can use the views and
                    // triggers that the ones before it created.
                    entry.check_nesting(rest)?;
                    let Some((mut stmt, end)) =
                        entry.conn.consume_stmt(rest).map_err(engine_error)?
                    else {
                        break;
                    };
                    if stmt.parameters_count() > 0 {
                        // Nothing can bind it, and unbound it reads as NULL.
                        return Err(other(
                            "a script takes no parameters: run this statement with execute()",
                        ));
                    }
                    let before = entry.conn.total_changes();
                    run_to_completion(&mut stmt)?;
                    // The engine's count is the last write's, and a statement
                    // that writes no rows leaves it standing.
                    let wrote = entry.conn.total_changes() != before;
                    results.push(ExecuteResult {
                        changes: if wrote {
                            entry.conn.changes().max(0) as u64
                        } else {
                            0
                        },
                        last_insert_rowid: match entry.conn.last_insert_rowid() {
                            0 => None,
                            id => Some(id),
                        },
                    });
                    rest = &rest[end..];
                }
                Ok(results)
            })
            .await
        })
    }

    fn cancel(&self, db: u64) -> BoxFuture<Result<(), ProviderError>> {
        let entry = self.conn(db);
        Box::pin(async move {
            // Not offloaded: `interrupt` sets an atomic flag and returns, and
            // the whole point is that it runs *while* a blocking step is in
            // flight on another thread. Handing it to that same pool could put
            // it behind the work it is meant to stop.
            entry?.conn.interrupt();
            Ok(())
        })
    }

    fn close(&self, db: u64) -> BoxFuture<Result<(), ProviderError>> {
        let removed = self.conns.lock().unwrap().remove(&db);
        Box::pin(async move {
            if let Some(entry) = removed {
                blocking(move || {
                    // The cached statements go first: they are the
                    // connection's, and closing it under them would leave
                    // programs pointing at a connection that no longer runs.
                    entry.statements.lock().unwrap().clear();
                    entry.conn.close().map_err(engine_error)
                })
                .await?;
            }
            Ok(())
        })
    }
}

/// Opens a database that exists only in memory.
///
/// The engine's storage is decided by **which `IO` it is handed**, and by
/// nothing else — `Database::open` uses the one it is given, and the path→IO
/// mapping lives in a convenience constructor we cannot use because we supply
/// our own VFS. So handing it the jailed VFS with a `:memory:` path produces a
/// *file* called `:memory:`, while `is_in_memory_db()` cheerfully reports
/// true. The dispatch is ours to make, and this is where it is made.
///
/// Nothing here touches the filesystem, so nothing here consults the jail.
fn open_in_memory(opts: &EmbeddedDbOptions) -> Result<ConnEntry, ProviderError> {
    let io: Arc<dyn IO> = Arc::new(MemoryIO::new());
    let mut open = OpenOptions::new(Arc::new(EsrunSqlite)).flags(OpenFlags::Create);
    if let Some(hexkey) = opts.hex_key.clone() {
        open = open
            .encryption(EncryptionOpts {
                cipher: opts
                    .cipher
                    .clone()
                    .unwrap_or_else(|| "aes256gcm".to_string()),
                hexkey,
            })
            .db_opts(DatabaseOpts::default().with_encryption(true));
    }
    // `:memory:` is still the path, because the engine reads it back through
    // `is_in_memory_db()` and bypasses its connection registry on it — two
    // behaviours that should agree with the storage rather than contradict it.
    let db = Database::open(io.clone(), ":memory:", open).map_err(engine_error)?;
    let conn = match &opts.hex_key {
        Some(key) => db
            .connect_with_encryption(Some(
                EncryptionKey::from_hex_string(key).map_err(engine_error)?,
            ))
            .map_err(engine_error)?,
        None => db.connect().map_err(engine_error)?,
    };
    confine_temp_storage(&conn);
    Ok(ConnEntry::new(conn, db, io))
}

/// Points the engine's scratch space at memory rather than at the OS temp
/// directory.
///
/// Not a tuning choice — a jail one. Some statements (`DROP TABLE`, a large
/// sort) ask the engine for a temp file, and it takes one from
/// `tempfile::tempdir()`: `/tmp/.tmpXXXX/tursodb_temp_file`, which is outside
/// the root jail by construction. Our VFS refuses it, correctly, and the
/// statement fails. Redirecting the path into the jail would mean recognising
/// the engine's own temp naming and leaving scratch files in the user's
/// project; memory needs neither.
///
/// The cost is real and worth stating: work that would have spilled to disk is
/// now bounded by memory instead. That is the same bound `runtime:fs` already
/// puts on temp files by refusing to use the OS temp directory (D25), so the
/// two agree rather than one of them being an exception.
fn confine_temp_storage(conn: &Arc<Connection>) {
    conn.set_temp_store(TempStore::Memory);
}

/// Reads rows from `cursor` until the encoded batch reaches `max_bytes` or the
/// statement is done.
///
/// The bound is **bytes and not row count**, so a table of wide rows does not
/// turn one read into a latency spike. It is checked *after* a row is written,
/// so a row wider than the whole budget still crosses whole — the bound shapes
/// batches, it does not truncate values.
fn fill_batch(cursor: &mut CursorEntry, max_bytes: usize) -> Result<RowBatch, ProviderError> {
    if cursor.done {
        return Ok(RowBatch {
            bytes: Vec::new(),
            rows: 0,
            done: true,
        });
    }
    let mut bytes = Vec::with_capacity(max_bytes.min(64 * 1024));
    let mut rows = 0u32;
    loop {
        let step = cursor.stmt.step();
        db_stack::stopped()?;
        match step.map_err(engine_error)? {
            StepResult::Row => {
                let row = cursor
                    .stmt
                    .row()
                    .ok_or_else(|| other("the engine reported a row and had none"))?;
                encode_row(&mut bytes, row.get_values())?;
                rows += 1;
                if bytes.len() >= max_bytes {
                    break;
                }
            }
            StepResult::Done => {
                cursor.done = true;
                break;
            }
            StepResult::Busy => return Err(busy()),
            StepResult::Interrupt => {
                return Err(coded(ErrorCode::Cancelled, "the query was interrupted"));
            }
            // The engine is asking to be driven, not answering.
            StepResult::IO | StepResult::Yield => continue,
            StepResult::Sleep { duration } => wait_as_asked(duration),
        }
    }
    Ok(RowBatch {
        bytes,
        rows,
        done: cursor.done,
    })
}

/// `StepResult::Sleep`: the engine's busy handler (set by `PRAGMA busy_timeout`)
/// asks for a pause before the next step, while another connection holds the
/// lock. Honoured rather than stepped through, which would spin a core for the
/// whole wait. Statements run on a blocking thread, so this parks that thread
/// and nothing else.
fn wait_as_asked(duration: std::time::Duration) {
    std::thread::sleep(duration);
}

/// Steps a statement to `Done`.
///
/// A statement run for its effect may still produce rows — `INSERT … RETURNING`,
/// or a `SELECT` someone ran through `execute`. Stepping past them is what makes
/// the effect happen; dropping them is what the caller asked for by not asking
/// for rows.
fn run_to_completion(stmt: &mut Statement) -> Result<(), ProviderError> {
    loop {
        let step = stmt.step();
        db_stack::stopped()?;
        match step.map_err(engine_error)? {
            StepResult::Row | StepResult::IO | StepResult::Yield => continue,
            StepResult::Sleep { duration } => wait_as_asked(duration),
            StepResult::Done => return Ok(()),
            StepResult::Busy => return Err(busy()),
            StepResult::Interrupt => {
                return Err(coded(ErrorCode::Cancelled, "the statement was interrupted"));
            }
        }
    }
}

/// Binds one parameter set to an already-prepared statement.
fn bind(stmt: &mut Statement, params: DbParams) -> Result<(), ProviderError> {
    for (i, value) in params.positional.into_iter().enumerate() {
        let index = NonZero::new(i + 1).expect("index is 1-based");
        stmt.bind_at(index, to_engine_value(value)?)
            .map_err(engine_error)?;
    }
    for (name, value) in params.named {
        let index = named_index(stmt, &name).ok_or_else(|| {
            // Named rather than ignored: a misspelled parameter binds nothing
            // and the statement then runs against NULL, which is a wrong answer
            // rather than an error.
            other(&format!("the statement has no parameter named {name:?}"))
        })?;
        stmt.bind_at(index, to_engine_value(value)?)
            .map_err(engine_error)?;
    }
    Ok(())
}

/// Finds a named parameter's slot.
///
/// The engine keeps a name as it was written, sigil and all, while the seam
/// takes names without one — a JS object's keys are `{ label: 1 }`, not
/// `{ ":label": 1 }`. SQLite spells the same parameter three ways, so each is
/// tried; a name given *with* a sigil is honoured first, so a caller who knows
/// the SQL's exact spelling is not second-guessed.
fn named_index(stmt: &Statement, name: &str) -> Option<NonZero<usize>> {
    let params = stmt.parameters();
    params.index(name).or_else(|| {
        [':', '@', '$']
            .iter()
            .find_map(|sigil| params.index(format!("{sigil}{name}")))
    })
}

fn to_engine_value(value: DbValue) -> Result<TursoValue, ProviderError> {
    Ok(match value {
        DbValue::Null => TursoValue::Null,
        DbValue::Integer(i) => TursoValue::Numeric(Numeric::Integer(i)),
        // NaN binds as NULL, which is SQLite's own answer for it: the storage
        // format has no NaN, and the alternative — refusing the bind — would
        // make `x / 0` in JS unrepresentable rather than merely unordered.
        DbValue::Real(f) => match NonNan::new(f) {
            Some(f) => TursoValue::Numeric(Numeric::Float(f)),
            None => TursoValue::Null,
        },
        DbValue::Text(t) => TursoValue::Text(Text::new(t)),
        // Fallible because the engine's blob allocation is fallible: a bind
        // large enough to fail should say so rather than abort the process.
        DbValue::Blob(b) => {
            TursoValue::from_slice(&b).map_err(|_| other("the parameter is too large to bind"))?
        }
    })
}

/// Appends one row in the `EmbeddedDb` layout: a back-filled length, the column
/// count, then each column as a length and a tagged payload.
///
/// The lengths are `i32` and the count `i16`, as the reader expects. A row
/// that does not fit them — a value or a row of 2 GiB, more than 32767
/// columns — is an error: a wrapped length would make the reader take the rest
/// of the batch as something else.
fn encode_row<'a>(
    out: &mut Vec<u8>,
    values: impl Iterator<Item = &'a TursoValue>,
) -> Result<(), ProviderError> {
    let too_large =
        || other("the row is too large to return (a row is at most 2 GiB and 32767 columns)");
    let start = out.len();
    // Both back-filled below. The count is the row's own rather than the
    // statement's as first described, so the two cannot disagree.
    out.extend_from_slice(&0i32.to_be_bytes());
    out.extend_from_slice(&0i16.to_be_bytes());
    let mut columns = 0i16;
    for value in values {
        if let Err(e) = encode_value(out, value) {
            out.truncate(start);
            return Err(e);
        }
        columns = match columns.checked_add(1) {
            Some(columns) => columns,
            None => {
                out.truncate(start);
                return Err(too_large());
            }
        };
    }
    let Ok(len) = i32::try_from(out.len() - start) else {
        out.truncate(start);
        return Err(too_large());
    };
    out[start..start + 4].copy_from_slice(&len.to_be_bytes());
    out[start + 4..start + 6].copy_from_slice(&columns.to_be_bytes());
    Ok(())
}

/// The `i32` length a payload of `bytes` plus its tag is written with.
fn payload_len(bytes: usize) -> Result<[u8; 4], ProviderError> {
    bytes
        .checked_add(1)
        .and_then(|n| i32::try_from(n).ok())
        .map(i32::to_be_bytes)
        .ok_or_else(|| other("a value is too large to return (at most 2 GiB)"))
}

fn encode_value(out: &mut Vec<u8>, value: &TursoValue) -> Result<(), ProviderError> {
    match value {
        // NULL is the absence of a payload, so it carries no tag: a length of
        // -1 is the whole of it, exactly as on the wire.
        TursoValue::Null => out.extend_from_slice(&(-1i32).to_be_bytes()),
        TursoValue::Numeric(Numeric::Integer(i)) => {
            out.extend_from_slice(&9i32.to_be_bytes());
            out.push(TAG_INTEGER);
            out.extend_from_slice(&i.to_be_bytes());
        }
        TursoValue::Numeric(Numeric::Float(f)) => {
            out.extend_from_slice(&9i32.to_be_bytes());
            out.push(TAG_REAL);
            out.extend_from_slice(&f64::from(*f).to_be_bytes());
        }
        TursoValue::Text(t) => {
            let bytes = t.as_str().as_bytes();
            out.extend_from_slice(&payload_len(bytes.len())?);
            out.push(TAG_TEXT);
            out.extend_from_slice(bytes);
        }
        TursoValue::Blob(b) => {
            let bytes = b.as_slice();
            out.extend_from_slice(&payload_len(bytes.len())?);
            out.push(TAG_BLOB);
            out.extend_from_slice(bytes);
        }
    }
    Ok(())
}

/// Runs `work` off the loop and flattens the join failure.
///
/// The engine drives its own I/O inside `step()`, so a call occupies its thread
/// until it finishes; on the loop's thread that would stall every other agent
/// for the length of a query.
async fn blocking<T, F>(work: F) -> Result<T, ProviderError>
where
    F: FnOnce() -> Result<T, ProviderError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(move || db_stack::run(work)).await {
        Ok(result) => result,
        Err(e) => Err(other(&format!("the database task failed: {e}"))),
    }
}

/// SQLite as the engine speaks it, with one defect worked around (D286).
///
/// `UPDATE` and `DELETE` record their table under the name as it was written,
/// and a column's `User.id` is looked up in lower case, so with a capital in
/// the name every such column is "no such table: user". The lookup goes by the
/// alias when there is one. Giving the statement a lower-case alias is the name
/// it should have been recorded under. The engine parses through here for a
/// first prepare, a script, and a re-prepare after the schema changed.
struct EsrunSqlite;

impl Dialect for EsrunSqlite {
    fn name(&self) -> &'static str {
        SqliteDialect.name()
    }

    fn parse(&self, sql: &str) -> turso_core::Result<(Option<Cmd>, usize)> {
        let (mut cmd, end) = SqliteDialect.parse(sql)?;
        if let Some(Cmd::Stmt(stmt) | Cmd::Explain(stmt) | Cmd::ExplainQueryPlan { stmt, .. }) =
            &mut cmd
            && let Stmt::Update(Update { tbl_name, .. }) | Stmt::Delete { tbl_name, .. } = stmt
        {
            let written = tbl_name.identifier();
            let normal = written.to_ascii_lowercase();
            if normal != written {
                tbl_name.alias = Some(Name::exact(normal));
            }
        }
        // A trigger's statements have no place for an alias, and are stored as
        // parsed here: the name itself is written in lower case, which names
        // the same table.
        if let Some(Cmd::Stmt(Stmt::CreateTrigger { commands, .. })) = &mut cmd {
            for command in commands {
                if let TriggerCmd::Update { tbl_name, .. } | TriggerCmd::Delete { tbl_name, .. } =
                    command
                {
                    *tbl_name = Name::exact(tbl_name.as_str().to_ascii_lowercase());
                }
            }
        }
        Ok((cmd, end))
    }

    fn parse_table_sql(&self, sql: &str, root_page: i64) -> turso_core::Result<BTreeTable> {
        SqliteDialect.parse_table_sql(sql, root_page)
    }

    fn parse_table_sql_ast(&self, sql: &str) -> turso_core::Result<Stmt> {
        SqliteDialect.parse_table_sql_ast(sql)
    }

    fn table_sql_for_replay(&self, sql: &str) -> turso_core::Result<String> {
        SqliteDialect.table_sql_for_replay(sql)
    }

    fn format_table_sql(
        &self,
        input: &str,
        tbl_name: &QualifiedName,
        body: &CreateTableBody,
    ) -> turso_core::Result<String> {
        SqliteDialect.format_table_sql(input, tbl_name, body)
    }

    fn format_rewritten_table_sql(&self, stmt: &Stmt) -> turso_core::Result<String> {
        SqliteDialect.format_rewritten_table_sql(stmt)
    }

    fn register_catalog(
        &self,
        schema: &mut Schema,
        enable_custom_types: bool,
    ) -> turso_core::Result<()> {
        SqliteDialect.register_catalog(schema, enable_custom_types)
    }

    fn resolve_function(&self, name: &str, arg_count: usize) -> turso_core::Result<Option<Func>> {
        SqliteDialect.resolve_function(name, arg_count)
    }
}

/// Refuses a statement that would reach the filesystem around the jail.
///
/// `VACUUM INTO '<path>'` writes a copy of the database to `<path>` — and
/// `turso_core` opens that file with a `PlatformIO` of its own rather than the
/// connection's [`JailedVfs`], so the path is never checked: it wrote outside
/// the project root, and its "already exists" check answered for any path on
/// the host. Parsed rather than matched as text, so a comment or a schema name
/// between the words changes nothing. A statement the parser cannot read is
/// left to the engine, which reports it.
///
/// Returns how many statements the text holds, counting one the parser cannot
/// read.
fn check_statements(sql: &str) -> Result<usize, ProviderError> {
    db_stack::check_text(sql)?;
    let mut statements = 0;
    for cmd in turso_parser::parser::Parser::new(sql.as_bytes()) {
        statements += 1;
        let Ok(cmd) = cmd else { break };
        let stmt = match &cmd {
            Cmd::Stmt(stmt) | Cmd::Explain(stmt) | Cmd::ExplainQueryPlan { stmt, .. } => stmt,
        };
        if let Stmt::Vacuum { into: Some(_), .. } = stmt {
            return Err(ProviderError::Other(
                "VACUUM INTO is not supported: the engine writes its output file around the \
                 filesystem jail. Copy the database file with runtime:fs instead."
                    .to_string(),
            ));
        }
    }
    Ok(statements)
}

/// [`check_statements`], and refuses more than one.
///
/// The engine prepares the first statement of a text and drops the rest without
/// a word, so `INSERT …; INSERT …` reported success for half of its work.
fn check_one_statement(sql: &str) -> Result<(), ProviderError> {
    if check_statements(sql)? > 1 {
        return Err(other(MULTIPLE_STATEMENTS));
    }
    Ok(())
}

/// The JS driver maps this to `ERR_DB_SYNTAX`, which is what PostgreSQL and
/// MySQL answer to the same text.
const MULTIPLE_STATEMENTS: &str =
    "multiple statements in one query: run a script with executeScript()";

fn engine_error(e: LimboError) -> ProviderError {
    // Carried as prose rather than classified here. The engine's error type is
    // not a code table — a constraint violation and a type mismatch are both
    // `InvalidArgument` with a message — so the classification a driver needs
    // is done where the backend's own vocabulary is known, in the JS driver
    // (D56). Turning one imprecise classification into another at this seam
    // would only lose the message on the way.
    ProviderError::Other(e.to_string())
}

fn busy() -> ProviderError {
    coded(
        ErrorCode::TimedOut,
        "the database is locked by another writer",
    )
}

fn coded(code: ErrorCode, message: &str) -> ProviderError {
    ProviderError::Coded {
        code,
        message: message.to_string(),
    }
}

fn other(message: &str) -> ProviderError {
    ProviderError::Other(message.to_string())
}

/// The human half of a [`ProviderError`], for wrapping into an engine error on
/// the way *down* — the engine's own error type is the only shape its `IO` may
/// return, so a jail refusal has to travel as one and is unwrapped again above.
fn provider_message(e: &ProviderError) -> String {
    e.to_string()
}

/// A jail refusal as the engine's error type, **keeping the I/O
/// classification**.
///
/// The engine tells "the file is not there" (it degrades a missing shared-WAL
/// coordination file to the legacy WAL path) from "the path is not allowed"
/// (a hard failure) by the error's *kind*, not its message. A refusal that
/// carries one of the kinds the engine acts on travels as that kind; anything
/// else — a jail escape, a scope refusal — is a plain failure, because there is
/// no file to speak of.
#[cfg(unix)]
fn engine_io_error(e: &ProviderError, op: &'static str) -> LimboError {
    let kind = match e.code() {
        Some(ErrorCode::NotFound) => Some(std::io::ErrorKind::NotFound),
        Some(ErrorCode::AlreadyExists) => Some(std::io::ErrorKind::AlreadyExists),
        Some(ErrorCode::PermissionDenied) => Some(std::io::ErrorKind::PermissionDenied),
        Some(ErrorCode::IsDirectory) => Some(std::io::ErrorKind::IsADirectory),
        Some(ErrorCode::NotDirectory) => Some(std::io::ErrorKind::NotADirectory),
        Some(ErrorCode::DirectoryNotEmpty) => Some(std::io::ErrorKind::DirectoryNotEmpty),
        _ => None,
    };
    match kind {
        Some(kind) => LimboError::CompletionError(CompletionError::IOError(kind, op)),
        None => LimboError::InvalidArgument(provider_message(e)),
    }
}

#[cfg(test)]
mod tests {

    /// A length the reader's `i32` cannot carry is an error rather than a
    /// wrapped number; so is a column count past `i16`. A refused row leaves
    /// the batch as it was.
    #[test]
    fn a_row_too_large_for_its_lengths_is_refused_and_leaves_nothing_behind() {
        assert!(super::payload_len(10).is_ok());
        assert!(super::payload_len(i32::MAX as usize - 1).is_ok());
        assert!(super::payload_len(i32::MAX as usize).is_err());
        assert!(super::payload_len(usize::MAX).is_err());

        let null = TursoValue::Null;
        let mut out = vec![7u8];
        let wide = std::iter::repeat_n(&null, i16::MAX as usize + 1);
        assert!(super::encode_row(&mut out, wide).is_err());
        assert_eq!(out, [7], "a refused row is taken back out");

        let mut out = Vec::new();
        super::encode_row(&mut out, std::iter::repeat_n(&null, 3)).unwrap();
        assert_eq!(&out[4..6], &3i16.to_be_bytes());
        assert_eq!(&out[0..4], &(out.len() as i32).to_be_bytes());
    }

    /// `VACUUM INTO` is refused however it is spelled, before the engine opens
    /// its output around the jail; text that merely mentions it is not.
    #[test]
    fn vacuum_into_is_refused_before_the_engine_sees_it() {
        for sql in [
            "VACUUM INTO '../out.db'",
            "vacuum/**/main/**/into '/tmp/out.db'",
            "VACUUM main INTO 'x.db'",
            "EXPLAIN VACUUM INTO 'x.db'",
            "SELECT 1; VACUUM INTO 'x.db'",
        ] {
            let err = check_statements(sql).expect_err(sql);
            assert!(
                err.to_string().starts_with("VACUUM INTO is not supported"),
                "{err}"
            );
        }
        for sql in [
            "VACUUM",
            "SELECT 'VACUUM INTO x'",
            "SELECT 1 /* VACUUM INTO 'x' */",
            "not sql at all",
        ] {
            assert!(check_statements(sql).is_ok(), "{sql}");
        }
    }

    /// Text after the first statement is a second statement, whether or not it
    /// parses; empty statements, comments and a trigger's body are not.
    #[test]
    fn more_than_one_statement_is_refused() {
        for sql in [
            "SELECT 1; SELECT 2",
            "SELECT 1; not sql",
            "SELECT ';'; SELECT 2;",
        ] {
            let err = check_one_statement(sql).expect_err(sql);
            assert_eq!(err.to_string(), MULTIPLE_STATEMENTS, "{sql}");
        }
        for sql in [
            "SELECT 1;",
            ";; SELECT 1 ;; -- done; really",
            "SELECT ';' /* ; */",
            "CREATE TRIGGER r AFTER INSERT ON t BEGIN DELETE FROM u; DELETE FROM v; END;",
            "not sql; at all",
        ] {
            assert!(check_one_statement(sql).is_ok(), "{sql}");
        }
    }
    use super::*;
    use crate::PathAllowlist;

    /// A jailed engine rooted at a fresh directory.
    fn engine(name: &str) -> (std::path::PathBuf, SystemEmbeddedDb) {
        let root = std::env::temp_dir().join(format!("esrun-db-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let fs = Arc::new(Jail::new(&root, &root));
        (root, SystemEmbeddedDb::new(fs))
    }

    fn opts() -> EmbeddedDbOptions {
        EmbeddedDbOptions::default()
    }

    async fn open(db: &SystemEmbeddedDb, path: &str) -> u64 {
        db.open(path.to_string(), opts()).await.unwrap()
    }

    async fn exec(db: &SystemEmbeddedDb, id: u64, sql: &str) -> ExecuteResult {
        db.execute(id, sql.to_string(), DbParams::default())
            .await
            .unwrap()
    }

    /// Runs a query and collects the whole result — the batch that came back
    /// with the query, plus whatever a cursor still holds.
    async fn collect(
        db: &SystemEmbeddedDb,
        id: u64,
        sql: &str,
        max_bytes: usize,
    ) -> (Vec<u8>, u32) {
        let result = db
            .query(id, sql.to_string(), DbParams::default(), max_bytes)
            .await
            .unwrap();
        let mut bytes = result.first.bytes;
        let mut rows = result.first.rows;
        let Some(cursor) = result.cursor else {
            return (bytes, rows);
        };
        loop {
            let batch = db.fetch(cursor, max_bytes).await.unwrap();
            bytes.extend_from_slice(&batch.bytes);
            rows += batch.rows;
            if batch.done {
                return (bytes, rows);
            }
        }
    }

    async fn try_exec(db: &SystemEmbeddedDb, id: u64, sql: &str) -> Result<(), String> {
        db.execute(id, sql.to_string(), DbParams::default())
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Rows `1..=depth`, each the child of the one before.
    fn tree(depth: usize) -> String {
        format!(
            "CREATE TABLE c (id INTEGER PRIMARY KEY, \
                             up INTEGER REFERENCES c (id) ON DELETE CASCADE);
             INSERT INTO c WITH RECURSIVE s (i) AS \
                (SELECT 1 UNION ALL SELECT i + 1 FROM s WHERE i < {depth}) \
                SELECT i, nullif(i - 1, 0) FROM s;"
        )
    }

    /// The depth of a cascade is in the rows, so nothing about the statement
    /// says it will not fit. It overflowed the stack, which ends the process
    /// (D292). Stopped instead, it leaves the rows and the transaction as they
    /// were, and at once: the engine calls it busy, and would wait and retry.
    #[tokio::test]
    async fn a_cascade_too_deep_for_the_stack_is_undone_and_reported() {
        let (_root, db) = engine("cascade-stack");
        let id = open(&db, "app.db").await;
        exec(&db, id, "PRAGMA foreign_keys = ON").await;
        exec(&db, id, "PRAGMA busy_timeout = 3600000").await;
        db.execute_script(id, tree(800)).await.unwrap();
        let started = std::time::Instant::now();
        for _ in 0..2 {
            let error = try_exec(&db, id, "DELETE FROM c WHERE id = 1").await;
            assert!(error.unwrap_err().contains("too many levels"));
        }
        exec(&db, id, "BEGIN").await;
        exec(&db, id, "INSERT INTO c VALUES (5000, NULL)").await;
        assert!(
            try_exec(&db, id, "DELETE FROM c WHERE id = 1")
                .await
                .is_err()
        );
        let returning = "DELETE FROM c WHERE id = 1 RETURNING id".to_string();
        assert!(
            db.query(id, returning, DbParams::default(), 1024)
                .await
                .is_err()
        );
        exec(&db, id, "COMMIT").await;
        // Nowhere near the hour that waiting would take, on any machine.
        assert!(started.elapsed() < std::time::Duration::from_secs(1800));
        // The deepest rows first, as the message says.
        let kept = exec(&db, id, "UPDATE c SET up = up").await;
        assert_eq!(kept.changes, 801);
        for from in [780, 760] {
            exec(&db, id, &format!("DELETE FROM c WHERE id = {from}")).await;
        }
        assert_eq!(exec(&db, id, "UPDATE c SET up = up").await.changes, 760);
        db.close(id).await.unwrap();
    }

    /// Each statement is small; what it reaches is not. Refused where it is
    /// used, whether that is a script, a cached statement or a temporary view,
    /// and there is a way out.
    #[tokio::test]
    async fn views_and_triggers_that_nest_too_deeply_are_refused() {
        let (_root, db) = engine("view-stack");
        let id = open(&db, "app.db").await;
        // Forty SELECTs each, so that seventy of them are over the limit.
        let arms = " UNION ALL SELECT 1".repeat(39);
        let chain = |create: &str, prefix: &str| {
            let views: String = (1..70)
                .map(|i| {
                    let before = i - 1;
                    format!("{create} {prefix}{i} AS SELECT x FROM {prefix}{before}{arms};\n")
                })
                .collect();
            format!("{create} {prefix}0 AS SELECT 1 AS x;\n{views}")
        };
        for (create, prefix) in [("CREATE VIEW", "v"), ("CREATE TEMP VIEW", "tv")] {
            let error = db
                .execute_script(id, chain(create, prefix))
                .await
                .map(|_| ())
                .unwrap_err();
            assert!(error.to_string().contains("nested too deeply"), "{error}");
            exec(&db, id, &format!("SELECT * FROM {prefix}3")).await;
        }
        exec(&db, id, "CREATE TABLE a (x)").await;
        exec(&db, id, "CREATE TABLE b (x)").await;
        // Triggers that lead back to each other are one cycle, not endless.
        exec(
            &db,
            id,
            "CREATE TRIGGER ab AFTER INSERT ON a BEGIN INSERT INTO b VALUES (new.x); END",
        )
        .await;
        exec(
            &db,
            id,
            "CREATE TRIGGER ba AFTER INSERT ON b BEGIN INSERT INTO a VALUES (new.x); END",
        )
        .await;
        exec(&db, id, "INSERT INTO a VALUES (1)").await;
        // Run, and so cached, before the trigger that makes it too deep.
        let arms = " UNION ALL SELECT 1".repeat(1000);
        let insert = format!("INSERT INTO a SELECT 1{arms}");
        exec(&db, id, &insert).await;
        let trigger = |arms: usize| {
            format!(
                "CREATE TEMP TRIGGER deep AFTER INSERT ON a WHEN new.x = 2 \
                 BEGIN INSERT INTO b SELECT 1{}; END",
                " UNION ALL SELECT 1".repeat(arms)
            )
        };
        assert!(try_exec(&db, id, &trigger(2200)).await.is_err());
        exec(&db, id, &trigger(1200)).await;
        let error = try_exec(&db, id, &insert).await;
        assert!(error.unwrap_err().contains("nested too deeply"));
        exec(&db, id, "INSERT INTO a VALUES (2)").await;
        exec(&db, id, "DROP VIEW v3").await;
        db.close(id).await.unwrap();
    }

    /// Many connections opening one new database at once. The engine shares a
    /// database between connections only once its file exists, so two opens
    /// racing to create it got a database each — and the second, finding a
    /// file with no pages beside the first's WAL, deleted that WAL as an
    /// orphan. What each connection wrote must still be there.
    #[tokio::test]
    async fn concurrent_opens_of_a_new_database_share_it() {
        for round in 0..30 {
            let (root, db) = engine(&format!("race-{round}"));
            let db = Arc::new(db);
            // Each connection writes as soon as it is open, while the others
            // may still be opening: that is the order that lost a WAL.
            let ids = futures_util::future::join_all((0..8).map(|n| {
                let db = db.clone();
                async move {
                    let id = db.open("new.db".to_string(), opts()).await?;
                    // One writer at a time is the engine's rule; a busy
                    // database is retried, as `runtime:workers` does.
                    for sql in [
                        "CREATE TABLE IF NOT EXISTS t (n INTEGER)".to_string(),
                        format!("INSERT INTO t VALUES ({n})"),
                    ] {
                        let mut tries = 0;
                        loop {
                            match db.execute(id, sql.clone(), DbParams::default()).await {
                                Ok(_) => break,
                                Err(e)
                                    if e.code() == Some(ErrorCode::TimedOut) && tries < 2_000 =>
                                {
                                    tries += 1;
                                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                                }
                                Err(e) => return Err(e),
                            }
                        }
                    }
                    Ok::<u64, ProviderError>(id)
                }
            }))
            .await
            .into_iter()
            .collect::<Result<Vec<u64>, _>>()
            .unwrap_or_else(|e| panic!("round {round}: {e:?}"));
            let (_, rows) = collect(&db, ids[0], "SELECT n FROM t", 1 << 20).await;
            assert_eq!(rows, 8, "round {round}: every connection's row is there");
            std::fs::remove_dir_all(&root).ok();
        }
    }

    #[tokio::test]
    async fn a_database_outside_the_jail_is_refused() {
        let (_root, db) = engine("escape");
        let err = db
            .open("../outside.db".to_string(), opts())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("outside"),
            "expected a jail refusal naming the path, got: {err}"
        );
    }

    /// The engine opens files nobody asked for. If only the path the caller
    /// named were checked, the write-ahead log beside it would reach the disk
    /// through a route no scope had judged — the hole the jailed VFS exists to
    /// close.
    #[tokio::test]
    async fn every_file_the_engine_opens_goes_through_the_scope() {
        let root = std::env::temp_dir().join(format!("esrun-db-wal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(root.join("other")).unwrap();
        let fs = Arc::new(
            Jail::new(&root, &root)
                .with_read_allowlist(PathAllowlist::parse(["data"], &root).unwrap())
                .with_write_allowlist(PathAllowlist::parse(["data"], &root).unwrap()),
        );
        let db = SystemEmbeddedDb::new(fs);

        let id = open(&db, "data/app.db").await;
        exec(&db, id, "CREATE TABLE t (a INTEGER)").await;
        exec(&db, id, "INSERT INTO t VALUES (1)").await;
        db.close(id).await.unwrap();

        // The sidecars landed inside the scope, beside the database, rather
        // than anywhere the engine felt like putting them.
        let strays: Vec<_> = std::fs::read_dir(root.join("other"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(
            strays.is_empty(),
            "engine wrote outside the scope: {strays:?}"
        );

        // And a database the write scope does not cover cannot be opened for
        // writing at all.
        let err = db
            .open("other/nope.db".to_string(), opts())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("is not an allowed path (write)"),
            "expected a scope refusal, got: {err}"
        );
    }

    #[tokio::test]
    async fn a_row_encodes_as_the_documented_layout() {
        let (_root, db) = engine("encode");
        let id = open(&db, "app.db").await;
        exec(
            &db,
            id,
            "CREATE TABLE t (i INTEGER, r REAL, s TEXT, b BLOB, n INTEGER)",
        )
        .await;
        exec(
            &db,
            id,
            "INSERT INTO t VALUES (7, 1.5, 'hi', x'0102', NULL)",
        )
        .await;

        let result = db
            .query(
                id,
                "SELECT i, r, s, b, n FROM t".to_string(),
                DbParams::default(),
                64 * 1024,
            )
            .await
            .unwrap();
        assert_eq!(
            result
                .columns
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["i", "r", "s", "b", "n"]
        );
        let (bytes, rows) = (result.first.bytes, result.first.rows);
        assert_eq!(rows, 1);

        let mut expected = Vec::new();
        expected.extend_from_slice(&0i32.to_be_bytes()); // back-filled
        expected.extend_from_slice(&5i16.to_be_bytes());
        expected.extend_from_slice(&9i32.to_be_bytes());
        expected.push(TAG_INTEGER);
        expected.extend_from_slice(&7i64.to_be_bytes());
        expected.extend_from_slice(&9i32.to_be_bytes());
        expected.push(TAG_REAL);
        expected.extend_from_slice(&1.5f64.to_be_bytes());
        expected.extend_from_slice(&3i32.to_be_bytes());
        expected.push(TAG_TEXT);
        expected.extend_from_slice(b"hi");
        expected.extend_from_slice(&3i32.to_be_bytes());
        expected.push(TAG_BLOB);
        expected.extend_from_slice(&[1, 2]);
        expected.extend_from_slice(&(-1i32).to_be_bytes());
        let len = expected.len() as i32;
        expected[0..4].copy_from_slice(&len.to_be_bytes());

        assert_eq!(bytes, expected);
    }

    /// The batch bound is bytes, not rows — and it shapes batches rather than
    /// truncating them, so a row wider than the whole budget still crosses.
    #[tokio::test]
    async fn a_batch_is_bounded_by_bytes_and_never_splits_a_row() {
        let (_root, db) = engine("batching");
        let id = open(&db, "app.db").await;
        exec(&db, id, "CREATE TABLE t (s TEXT)").await;
        for _ in 0..8 {
            exec(&db, id, "INSERT INTO t VALUES (printf('%.*c', 100, 'x'))").await;
        }

        let result = db
            .query(id, "SELECT s FROM t".to_string(), DbParams::default(), 150)
            .await
            .unwrap();
        assert_eq!(
            result.first.rows, 2,
            "a 150-byte budget holds two ~110-byte rows"
        );
        assert!(!result.first.done);
        let cursor = result
            .cursor
            .expect("an unfinished result keeps its cursor");
        let mut more = 0;
        loop {
            let batch = db.fetch(cursor, 150).await.unwrap();
            more += batch.rows;
            if batch.done {
                break;
            }
        }
        assert_eq!(more, 6);

        // A budget smaller than one row still yields that row, whole.
        let one = db
            .query(id, "SELECT s FROM t".to_string(), DbParams::default(), 1)
            .await
            .unwrap();
        assert_eq!(one.first.rows, 1);
        assert!(one.first.bytes.len() > 100);
        db.close_cursor(one.cursor.unwrap()).await.unwrap();
    }

    #[tokio::test]
    async fn parameters_bind_by_position_and_by_name() {
        let (_root, db) = engine("params");
        let id = open(&db, "app.db").await;
        exec(&db, id, "CREATE TABLE t (a INTEGER, b TEXT)").await;
        db.execute(
            id,
            "INSERT INTO t VALUES (?, :label)".to_string(),
            DbParams {
                positional: vec![DbValue::Integer(42)],
                named: vec![("label".to_string(), DbValue::Text("ok".to_string()))],
            },
        )
        .await
        .unwrap();

        let result = db
            .query(
                id,
                "SELECT b FROM t WHERE a = ?".to_string(),
                DbParams {
                    positional: vec![DbValue::Integer(42)],
                    named: Vec::new(),
                },
                4096,
            )
            .await
            .unwrap();
        assert_eq!(result.first.rows, 1);
        assert!(result.cursor.is_none());
    }

    fn positional(values: Vec<DbValue>) -> DbParams {
        DbParams {
            positional: values,
            named: Vec::new(),
        }
    }

    /// Cached statements count, per connection.
    fn cached(db: &SystemEmbeddedDb, id: u64) -> usize {
        db.conn(id)
            .unwrap()
            .statements
            .lock()
            .unwrap()
            .entries
            .len()
    }

    /// A statement run once is kept and the next run of the same text reuses
    /// it; one still open in a result set is not in the cache, so a second
    /// result over the same text gets its own.
    #[tokio::test]
    async fn a_statement_is_prepared_once_and_reused() {
        let (_root, db) = engine("stmt-cache");
        let id = open(&db, "app.db").await;
        exec(&db, id, "CREATE TABLE t (a INTEGER)").await;
        for i in 0..5 {
            db.execute(
                id,
                "INSERT INTO t VALUES (?)".to_string(),
                positional(vec![DbValue::Integer(i)]),
            )
            .await
            .unwrap();
        }
        assert_eq!(cached(&db, id), 2, "the CREATE and the INSERT, once each");

        let open_a = db
            .query(id, "SELECT a FROM t".to_string(), DbParams::default(), 1)
            .await
            .unwrap();
        let open_b = db
            .query(id, "SELECT a FROM t".to_string(), DbParams::default(), 1)
            .await
            .unwrap();
        let (a, b) = (open_a.cursor.unwrap(), open_b.cursor.unwrap());
        assert_ne!(a, b);
        assert_eq!(cached(&db, id), 2, "a statement in use is not in the cache");
        db.close_cursor(a).await.unwrap();
        db.close_cursor(b).await.unwrap();
        assert_eq!(cached(&db, id), 3, "and comes back when its result closes");
        let (_, rows) = collect(&db, id, "SELECT a FROM t", 4096).await;
        assert_eq!(rows, 5);
    }

    /// A reused statement starts with no bindings: a parameter the second
    /// caller did not pass is NULL, not the first caller's value.
    #[tokio::test]
    async fn a_reused_statement_forgets_the_last_bindings() {
        let (_root, db) = engine("stmt-bindings");
        let id = open(&db, "app.db").await;
        exec(&db, id, "CREATE TABLE t (a INTEGER, b INTEGER)").await;
        let insert = "INSERT INTO t VALUES (?, ?)";
        db.execute(
            id,
            insert.to_string(),
            positional(vec![DbValue::Integer(1), DbValue::Integer(10)]),
        )
        .await
        .unwrap();
        db.execute(
            id,
            insert.to_string(),
            positional(vec![DbValue::Integer(2)]),
        )
        .await
        .unwrap();
        let result = db
            .query(
                id,
                "SELECT count(*) FROM t WHERE a = 2 AND b IS NULL".to_string(),
                DbParams::default(),
                4096,
            )
            .await
            .unwrap();
        // One row, one column: [len:4][cols:2][len:4][tag][i64].
        let count = i64::from_be_bytes(result.first.bytes[11..19].try_into().unwrap());
        assert_eq!(count, 1);
    }

    /// The schema changing under a cached statement is the engine's to notice:
    /// the next run re-prepares and sees the new shape.
    #[tokio::test]
    async fn a_cached_statement_follows_the_schema() {
        let (_root, db) = engine("stmt-schema");
        let id = open(&db, "app.db").await;
        exec(&db, id, "CREATE TABLE t (a INTEGER)").await;
        exec(&db, id, "INSERT INTO t VALUES (1)").await;
        let first = db
            .query(id, "SELECT * FROM t".to_string(), DbParams::default(), 4096)
            .await
            .unwrap();
        assert_eq!(first.columns.len(), 1);
        exec(&db, id, "ALTER TABLE t ADD COLUMN b TEXT").await;
        let second = db
            .query(id, "SELECT * FROM t".to_string(), DbParams::default(), 4096)
            .await
            .unwrap();
        assert_eq!(second.columns.len(), 2);
        assert_eq!(second.first.rows, 1);
    }

    /// A statement that failed is dropped, not cached: the next caller gets a
    /// fresh prepare and a clean answer.
    #[tokio::test]
    async fn a_failed_statement_is_not_kept() {
        let (_root, db) = engine("stmt-failed");
        let id = open(&db, "app.db").await;
        exec(&db, id, "CREATE TABLE t (a INTEGER PRIMARY KEY)").await;
        let insert = "INSERT INTO t VALUES (?)";
        db.execute(
            id,
            insert.to_string(),
            positional(vec![DbValue::Integer(1)]),
        )
        .await
        .unwrap();
        let before = cached(&db, id);
        let duplicate = db
            .execute(
                id,
                insert.to_string(),
                positional(vec![DbValue::Integer(1)]),
            )
            .await;
        assert!(duplicate.is_err());
        assert_eq!(cached(&db, id), before - 1, "the failed statement went");
        db.execute(
            id,
            insert.to_string(),
            positional(vec![DbValue::Integer(2)]),
        )
        .await
        .unwrap();
        assert_eq!(cached(&db, id), before);
    }

    /// A misspelled name binds nothing, and a statement run against an unbound
    /// parameter compares against NULL — a wrong answer rather than an error.
    #[tokio::test]
    async fn an_unknown_parameter_name_is_refused() {
        let (_root, db) = engine("bad-param");
        let id = open(&db, "app.db").await;
        exec(&db, id, "CREATE TABLE t (a INTEGER)").await;
        let err = db
            .execute(
                id,
                "INSERT INTO t VALUES (:value)".to_string(),
                DbParams {
                    positional: Vec::new(),
                    named: vec![("valeu".to_string(), DbValue::Integer(1))],
                },
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("valeu"), "got: {err}");
    }

    #[tokio::test]
    async fn a_read_only_database_cannot_be_written() {
        let (root, db) = engine("readonly");
        let id = open(&db, "app.db").await;
        exec(&db, id, "CREATE TABLE t (a INTEGER)").await;
        db.close(id).await.unwrap();
        assert!(root.join("app.db").exists());

        let ro = db
            .open(
                "app.db".to_string(),
                EmbeddedDbOptions {
                    read_only: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let err = db
            .execute(
                ro,
                "INSERT INTO t VALUES (1)".to_string(),
                DbParams::default(),
            )
            .await
            .unwrap_err();
        assert!(!err.to_string().is_empty());
    }

    #[tokio::test]
    async fn a_cursor_can_be_abandoned_before_it_is_exhausted() {
        let (_root, db) = engine("abandon");
        let id = open(&db, "app.db").await;
        exec(&db, id, "CREATE TABLE t (a INTEGER)").await;
        for _ in 0..50 {
            exec(&db, id, "INSERT INTO t VALUES (1)").await;
        }
        let result = db
            .query(id, "SELECT a FROM t".to_string(), DbParams::default(), 16)
            .await
            .unwrap();
        assert!(!result.first.done);
        let cursor = result
            .cursor
            .expect("an unfinished result keeps its cursor");
        db.close_cursor(cursor).await.unwrap();
        // Idempotent, and a fetch afterwards is a closed-cursor error rather
        // than a step into a freed statement.
        db.close_cursor(cursor).await.unwrap();
        assert!(db.fetch(cursor, 16).await.is_err());
    }

    /// A result that fits one batch is finished by the query itself: no cursor
    /// is handed out, so there is nothing to fetch and nothing to close. A
    /// larger one leaves the cursor behind, as before.
    #[tokio::test]
    async fn a_small_result_leaves_no_cursor_to_close() {
        let (_root, db) = engine("inline-batch");
        let id = open(&db, "app.db").await;
        exec(&db, id, "CREATE TABLE t (a INTEGER, pad TEXT)").await;
        exec(&db, id, "INSERT INTO t VALUES (1, 'x')").await;

        let small = db
            .query(
                id,
                "SELECT a FROM t".to_string(),
                DbParams::default(),
                64 * 1024,
            )
            .await
            .unwrap();
        assert!(small.cursor.is_none(), "a one-row result minted a cursor");
        assert_eq!(small.first.rows, 1);
        assert!(small.first.done);

        // The same query under a budget too small to finish keeps its cursor.
        let large = db
            .query(id, "SELECT a FROM t".to_string(), DbParams::default(), 1)
            .await
            .unwrap();
        assert_eq!(large.first.rows, 1);
        // One row filled the budget, so the statement was not stepped to the
        // end and the cursor has to stay open to find out.
        assert!(large.cursor.is_some());
        db.close_cursor(large.cursor.unwrap()).await.unwrap();
    }

    #[tokio::test]
    async fn execute_many_runs_one_statement_over_many_parameter_sets() {
        let (_root, db) = engine("execute-many");
        let id = open(&db, "app.db").await;
        exec(&db, id, "CREATE TABLE t (a INTEGER, b TEXT)").await;

        let sets: Vec<DbParams> = (0..1000)
            .map(|i| DbParams {
                positional: vec![DbValue::Integer(i), DbValue::Text(format!("row-{i}"))],
                named: Vec::new(),
            })
            .collect();
        let result = db
            .execute_many(id, "INSERT INTO t VALUES (?, ?)".to_string(), sets)
            .await
            .unwrap();
        assert_eq!(result.changes, 1000);
        assert!(result.last_insert_rowid.is_some());

        let cursor = db
            .query(
                id,
                "SELECT count(*) AS n, sum(a) AS s FROM t".to_string(),
                DbParams::default(),
                4096,
            )
            .await
            .unwrap();
        assert_eq!(cursor.first.rows, 1);
        assert!(cursor.cursor.is_none());
    }

    /// A set that fails stops the batch — the statement is prepared once and
    /// reused, so a bad bind must not leave the next set running against the
    /// previous one's values.
    #[tokio::test]
    async fn a_failing_set_stops_the_batch() {
        let (_root, db) = engine("execute-many-fail");
        let id = open(&db, "app.db").await;
        exec(&db, id, "CREATE TABLE t (a INTEGER PRIMARY KEY)").await;
        let sets = vec![
            DbParams {
                positional: vec![DbValue::Integer(1)],
                named: Vec::new(),
            },
            DbParams {
                positional: vec![DbValue::Integer(1)],
                named: Vec::new(),
            },
        ];
        let err = db
            .execute_many(id, "INSERT INTO t VALUES (?)".to_string(), sets)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("UNIQUE"), "got: {err}");
    }

    /// The engine asks for a scratch file for some statements, and takes it
    /// from the OS temp directory — which is outside the root jail by
    /// construction, so the VFS refuses it and the statement fails. Found by
    /// the conformance suite, which drops its table between checks.
    #[tokio::test]
    async fn a_statement_needing_scratch_space_does_not_reach_for_the_os_temp_dir() {
        let (root, db) = engine("temp-store");
        let id = open(&db, "app.db").await;
        exec(&db, id, "CREATE TABLE t (a INTEGER)").await;
        exec(&db, id, "INSERT INTO t VALUES (1)").await;
        // The statement that reaches for scratch space.
        db.execute(id, "DROP TABLE t".to_string(), DbParams::default())
            .await
            .expect("a drop must not need a file outside the jail");
        exec(&db, id, "CREATE TABLE t (a INTEGER)").await;
        db.close(id).await.unwrap();

        // Nothing scratch-shaped was left inside the jail either — the scratch
        // space is memory, not a file somewhere more convenient.
        let names: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().all(|n| n.starts_with("app.db")),
            "scratch files were left behind: {names:?}"
        );
    }

    /// The engine picks its storage from the `IO` it is handed and from nothing
    /// else, so an in-memory database is one we hand `MemoryIO` — not one we
    /// name `:memory:`. Handing it the jailed VFS with that path produces a
    /// *file* called `:memory:` while `is_in_memory_db()` reports true, which
    /// is what this test exists to keep from coming back.
    #[tokio::test]
    async fn an_in_memory_database_touches_no_filesystem() {
        let (root, db) = engine("memory");
        let id = db
            .open(
                String::new(),
                EmbeddedDbOptions {
                    in_memory: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        exec(&db, id, "CREATE TABLE t (a INTEGER)").await;
        exec(&db, id, "INSERT INTO t VALUES (1)").await;
        let (_bytes, rows) = collect(&db, id, "SELECT a FROM t", 4096).await;
        assert_eq!(rows, 1);

        let left: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(
            left.is_empty(),
            "an in-memory database wrote files: {left:?}"
        );

        // Each open is its own database. Nothing is shared by name, which is
        // why the named spelling is refused a layer up rather than silently
        // handing back a second empty one.
        let other = db
            .open(
                String::new(),
                EmbeddedDbOptions {
                    in_memory: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(
            db.query(
                other,
                "SELECT a FROM t".to_string(),
                DbParams::default(),
                4096
            )
            .await
            .is_err()
        );
        db.close(id).await.unwrap();
        db.close(other).await.unwrap();
    }

    /// A path arriving beside `in_memory` is ignored, not opened. The op above
    /// takes no path at all, so this is belt and braces — but the trait says
    /// "ignored", and a provider that quietly honoured it would turn an ungated
    /// op into a way to open any file.
    #[tokio::test]
    async fn an_in_memory_open_ignores_a_path_entirely() {
        let (root, db) = engine("memory-path");
        let id = db
            .open(
                "../../../etc/passwd".to_string(),
                EmbeddedDbOptions {
                    in_memory: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        exec(&db, id, "CREATE TABLE t (a INTEGER)").await;
        db.close(id).await.unwrap();
        assert!(std::fs::read_dir(&root).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn an_encrypted_database_needs_its_key_to_reopen() {
        let (_root, db) = engine("encrypted");
        let key = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        let with_key = || EmbeddedDbOptions {
            hex_key: Some(key.to_string()),
            ..Default::default()
        };
        let id = db.open("secret.db".to_string(), with_key()).await.unwrap();
        exec(&db, id, "CREATE TABLE t (a INTEGER)").await;
        exec(&db, id, "INSERT INTO t VALUES (1)").await;
        db.close(id).await.unwrap();

        let reopened = db.open("secret.db".to_string(), with_key()).await.unwrap();
        let (_bytes, rows) = collect(&db, reopened, "SELECT a FROM t", 4096).await;
        assert_eq!(rows, 1);
        db.close(reopened).await.unwrap();

        // Without the key the pages are noise, not a database.
        let plain = db.open("secret.db".to_string(), opts()).await;
        let failed = match plain {
            Err(_) => true,
            Ok(id) => db
                .query(id, "SELECT a FROM t".to_string(), DbParams::default(), 4096)
                .await
                .is_err(),
        };
        assert!(failed, "an encrypted database opened without its key");
    }
}
