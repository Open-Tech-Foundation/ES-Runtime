//! Keeps the SQL engine from running out of stack (DECISIONS.md D292).
//!
//! `turso_core` recurses: over a statement's nesting, over the views and
//! triggers it reaches, and over rows, when a cascade deletes a tree that is
//! stored in one table. A stack overflow is not an error in Rust. It ends the
//! process, whatever else that process was serving. Three things together
//! prevent it:
//!
//! - engine work runs on a stack of [`STACK`] bytes ([`run`], [`builder`]);
//! - [`Nesting`] estimates what compiling a statement needs, and refuses it
//!   before the engine sees it;
//! - [`guard`] measures the stack while a statement runs, for the depth that
//!   comes from data and cannot be known beforehand.
//!
//! What is left is a database file whose stored SQL is itself nested thousands
//! deep: the engine parses that while opening, before any of this can look.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

use es_runtime_providers::ProviderError;
use turso_core::Connection;
use turso_core::schema::Schema;
use turso_parser::ast::RefAct;
use turso_parser::lexer::Lexer;
use turso_parser::token::TokenType;

/// The stack engine work runs on. Reserved, not used: a page costs memory only
/// once something has reached it.
///
/// An unoptimised build of the engine uses up to eight times the stack for the
/// same statement, so it is given eight times as much and the limits below hold
/// for both.
pub(crate) const STACK: usize = if cfg!(debug_assertions) { 512 } else { 64 } * 1024 * 1024;

/// How much of [`STACK`] a running statement may use before it is stopped. The
/// rest is for what the engine does below the point where it asks.
///
/// Tests stop early: a cascade takes time that grows with the square of its
/// depth, and the real figure is thousands of levels.
const RUNNING: usize = if cfg!(test) {
    4 * 1024 * 1024
} else {
    STACK / 4 * 3
};

/// The most a statement may be estimated to need, in KiB of the release build's
/// stack.
const COMPILING: u32 = 48 * 1024;

/// Upper estimates, in KiB, from the deepest nesting that survives a given
/// stack: a `SELECT` inside another took 6 to 18, and each took its share of an
/// expression's 100 levels, which is where the parser stops.
const PER_SELECT: u32 = 24;
const PER_OPERATOR: u32 = 12;
const PER_CASCADE: u32 = 40;
const MAX_EXPRESSION: u32 = 100;

/// Instructions between two looks at the stack. A nested program runs more than
/// this before it can start another.
const CHECK_EVERY: u64 = 32;

thread_local! {
    /// Whether this thread was started with [`STACK`] bytes.
    static ROOMY: Cell<bool> = const { Cell::new(false) };
    /// Where the stack stood when the current piece of work began.
    static BASE: Cell<usize> = const { Cell::new(0) };
    /// Whether [`guard`] stopped the current piece of work.
    static STOPPED: Cell<bool> = const { Cell::new(false) };
}

/// A tokio runtime builder whose blocking threads have room for the engine.
///
/// Every runtime a host drives an agent on is built from this. One that is not
/// still works: [`run`] sees a small stack and starts a thread of its own, which
/// only costs time.
pub fn builder() -> tokio::runtime::Builder {
    let mut builder = tokio::runtime::Builder::new_current_thread();
    builder
        .enable_all()
        .thread_stack_size(STACK)
        // Called on the threads the runtime starts, which are the ones the
        // size above applies to, and not on the one that drives it.
        .on_thread_start(|| ROOMY.with(|roomy| roomy.set(true)));
    builder
}

/// Runs engine work with [`STACK`] bytes under it. Called on a blocking thread.
pub(crate) fn run<T: Send>(
    work: impl FnOnce() -> Result<T, ProviderError> + Send,
) -> Result<T, ProviderError> {
    let work = || {
        BASE.with(|base| base.set(position()));
        STOPPED.with(|stopped| stopped.set(false));
        work()
    };
    if ROOMY.with(Cell::get) {
        return work();
    }
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .name("sqlite".to_string())
            .stack_size(STACK)
            .spawn_scoped(scope, work)
            .map_err(|e| ProviderError::Other(format!("cannot start a database thread: {e}")))?;
        thread
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// Stops a statement of this connection that has used up its share of the stack.
///
/// The engine calls back every few instructions, from the innermost of the
/// programs it is running, so where the callback finds itself is how deep they
/// go. It can only say "stop"; [`stopped`] is how the caller learns why.
pub(crate) fn guard(conn: &Connection) {
    conn.set_progress_handler(
        CHECK_EVERY,
        Some(Box::new(|| {
            // The stack grows downwards on every platform this builds for.
            let used = BASE.with(Cell::get).saturating_sub(position());
            let stop = used > RUNNING;
            if stop {
                STOPPED.with(|stopped| stopped.set(true));
            }
            stop
        })),
    );
}

/// The error for a statement [`guard`] stopped, if it did.
///
/// Asked after every step. The engine reports the stop as a busy database when
/// it comes from a nested program, and would try again until the busy timeout.
pub(crate) fn stopped() -> Result<(), ProviderError> {
    if STOPPED.with(Cell::get) {
        return Err(ProviderError::Other(
            "too many levels of trigger or foreign key recursion: the statement was undone. \
             Delete or update the rows in smaller steps, starting from the deepest."
                .to_string(),
        ));
    }
    Ok(())
}

/// The address of a local, which is where the stack stands.
#[inline(never)]
fn position() -> usize {
    let marker = 0u8;
    std::ptr::from_ref(std::hint::black_box(&marker)) as usize
}

/// What a connection's schema adds to the statements that use it.
#[derive(Default)]
pub(crate) struct Nesting {
    /// The schema `costs` was worked out for.
    schema: Weak<Schema>,
    /// By lower-case name: the most stack a view, or a write to a table, needs.
    costs: HashMap<String, u32>,
    /// Temporary views and triggers this connection asked for, by name. The
    /// engine keeps them where they cannot be read back. One that has been
    /// dropped since still counts.
    temporary: HashMap<String, Object>,
}

/// A view or a trigger.
struct Object {
    /// The table a trigger is on; `None` for a view.
    on: Option<String>,
    sql: String,
}

impl Nesting {
    /// Whether the schema has not changed since [`check`](Self::check) last
    /// looked, so that a statement it let through is still fine.
    pub(crate) fn is_current(&self, conn: &Connection) -> bool {
        std::ptr::eq(self.schema.as_ptr(), Arc::as_ptr(&conn.current_schema()))
    }

    /// Whether `sql`, whose text has passed [`check_text`], has nothing more to
    /// be checked for: the schema adds nothing to it, and it does not create
    /// anything that would.
    pub(crate) fn is_flat(&mut self, conn: &Connection, sql: &str) -> bool {
        self.refresh(conn);
        let first = Lexer::new(sql.as_bytes())
            .map_while(Result::ok)
            .map(|token| token.token_type)
            .find(|kind| !matches!(kind, TokenType::TK_NONE | TokenType::TK_SEMI));
        self.costs.is_empty() && first != Some(TokenType::TK_CREATE)
    }

    fn refresh(&mut self, conn: &Connection) {
        let schema = conn.current_schema();
        if !std::ptr::eq(self.schema.as_ptr(), Arc::as_ptr(&schema)) {
            self.costs = costs(&schema, &self.temporary);
            self.schema = Arc::downgrade(&schema);
        }
    }

    /// Notes a temporary view, or a temporary trigger `on` a table.
    pub(crate) fn add_temporary(&mut self, name: &str, on: Option<&str>, sql: &str) {
        let object = Object {
            on: on.map(str::to_ascii_lowercase),
            sql: sql.to_string(),
        };
        self.temporary.insert(name.to_ascii_lowercase(), object);
        self.schema = Weak::new();
    }

    /// Refuses a statement that would need too much stack to compile, counting
    /// the views, triggers and cascades it reaches.
    pub(crate) fn check(&mut self, conn: &Connection, sql: &str) -> Result<(), ProviderError> {
        self.refresh(conn);
        let mut reached = 0;
        if !self.costs.is_empty() {
            names(sql, |name| {
                reached = reached.max(self.costs.get(name).copied().unwrap_or(0));
            });
        }
        within(own_cost(sql).saturating_add(reached))
    }
}

/// Refuses text that would need too much stack by itself. Before it is parsed:
/// the parser recurses too.
pub(crate) fn check_text(sql: &str) -> Result<(), ProviderError> {
    within(own_cost(sql))
}

fn within(cost: u32) -> Result<(), ProviderError> {
    if cost > COMPILING {
        return Err(ProviderError::Other(
            "the statement is nested too deeply: together with the views, triggers and foreign \
             keys it uses, it has too many SELECTs inside or after one another"
                .to_string(),
        ));
    }
    Ok(())
}

/// What the text needs, whatever its names stand for. Of several statements,
/// the one that needs most.
fn own_cost(sql: &str) -> u32 {
    let (mut most, mut selects, mut operators) = (0u32, 0u32, 0u32);
    let cost = |selects: u32, operators: u32| {
        selects
            .saturating_mul(PER_SELECT)
            .saturating_add(operators.min(MAX_EXPRESSION) * PER_OPERATOR)
    };
    // What the lexer cannot read, the parser will report.
    for token in Lexer::new(sql.as_bytes()).map_while(Result::ok) {
        match token.token_type {
            TokenType::TK_SEMI => {
                most = most.max(cost(selects, operators));
                (selects, operators) = (0, 0);
            }
            TokenType::TK_SELECT | TokenType::TK_VALUES => selects = selects.saturating_add(1),
            // Nothing that nests, however many there are.
            TokenType::TK_NONE
            | TokenType::TK_ID
            | TokenType::TK_STRING
            | TokenType::TK_INTEGER
            | TokenType::TK_FLOAT
            | TokenType::TK_BLOB
            | TokenType::TK_VARIABLE
            | TokenType::TK_COMMA
            | TokenType::TK_DOT
            | TokenType::TK_RP => {}
            _ => operators = operators.saturating_add(1),
        }
    }
    most.max(cost(selects, operators))
}

/// Calls `each` with every word of the text that could be a name, in lower case
/// and without its quotes. Keywords too: many are allowed as names.
fn names(sql: &str, mut each: impl FnMut(&str)) {
    for token in Lexer::new(sql.as_bytes()).map_while(Result::ok) {
        let Ok(word) = std::str::from_utf8(token.value) else {
            continue;
        };
        match word.as_bytes().first() {
            Some(&quote @ (b'"' | b'`' | b'\'')) if word.len() >= 2 => {
                let quote = char::from(quote).to_string();
                let inner = word[1..word.len() - 1].replace(&quote.repeat(2), &quote);
                each(&inner.to_ascii_lowercase());
            }
            Some(first) if first.is_ascii_alphabetic() || *first == b'_' || *first >= 0x80 => {
                each(&word.to_ascii_lowercase());
            }
            _ => {}
        }
    }
}

/// What each table and view needs, by name; empty when nothing in the schema
/// nests.
///
/// A graph: a view leads to what it reads, a table to its triggers and to the
/// tables a cascade from it changes, a trigger to what it names. What a node
/// needs is the most expensive path from it. Around a cycle no path is longer
/// than all of its members together, since the engine compiles a trigger once.
fn costs(schema: &Schema, temporary: &HashMap<String, Object>) -> HashMap<String, u32> {
    let mut graph = Graph::default();
    for table in schema.tables.values().filter_map(|table| table.btree()) {
        for key in &table.foreign_keys {
            if [key.on_delete, key.on_update]
                .iter()
                .any(|act| matches!(act, RefAct::Cascade | RefAct::SetNull | RefAct::SetDefault))
            {
                let child = graph.named(&table.name);
                let parent = graph.named(&key.parent_table);
                graph.own[child] = PER_CASCADE;
                graph.leads_to[parent].push(child);
            }
        }
    }
    let mut texts = Vec::new();
    for view in schema.views.values() {
        texts.push((graph.named(&view.name), view.sql.as_str()));
    }
    for trigger in schema.triggers.values().flatten() {
        texts.push((graph.trigger(&trigger.table_name), trigger.sql.as_str()));
    }
    for (name, object) in temporary {
        let node = match &object.on {
            Some(table) => graph.trigger(table),
            None => graph.named(name),
        };
        texts.push((node, object.sql.as_str()));
    }
    for (node, sql) in texts {
        graph.own[node] = graph.own[node].saturating_add(own_cost(sql));
        names(sql, |name| {
            if let Some(&other) = graph.by_name.get(name)
                && other != node
            {
                graph.leads_to[node].push(other);
            }
        });
    }
    let total = graph.totals();
    let Graph { by_name, .. } = graph;
    by_name
        .into_iter()
        .map(|(name, node)| (name, total[node]))
        .collect()
}

#[derive(Default)]
struct Graph {
    by_name: HashMap<String, usize>,
    own: Vec<u32>,
    leads_to: Vec<Vec<usize>>,
}

impl Graph {
    fn node(&mut self) -> usize {
        self.own.push(0);
        self.leads_to.push(Vec::new());
        self.own.len() - 1
    }

    fn named(&mut self, name: &str) -> usize {
        let name = name.to_ascii_lowercase();
        if let Some(&node) = self.by_name.get(&name) {
            return node;
        }
        let node = self.node();
        self.by_name.insert(name, node);
        node
    }

    /// A trigger has no name another object could use, only its table.
    fn trigger(&mut self, table: &str) -> usize {
        let table = self.named(table);
        let node = self.node();
        self.leads_to[table].push(node);
        node
    }

    /// The most expensive path from each node, a cycle counting as one node
    /// that costs what its members do. Tarjan's algorithm, which finishes a
    /// cycle only after everything it leads to; with a stack of its own, since
    /// the depth it goes to is the one being measured.
    fn totals(&self) -> Vec<u32> {
        const UNSEEN: usize = usize::MAX;
        let count = self.own.len();
        let mut total = vec![0u32; count];
        let mut order = vec![UNSEEN; count];
        let mut lowest = vec![0usize; count];
        let mut open = vec![false; count];
        let mut path = Vec::new();
        let mut visiting = Vec::new();
        let mut next = 0;
        for start in 0..count {
            if order[start] != UNSEEN {
                continue;
            }
            visiting.push((start, 0));
            while let Some((node, edge)) = visiting.pop() {
                if edge == 0 {
                    order[node] = next;
                    lowest[node] = next;
                    next += 1;
                    open[node] = true;
                    path.push(node);
                }
                if let Some(&to) = self.leads_to[node].get(edge) {
                    visiting.push((node, edge + 1));
                    if order[to] == UNSEEN {
                        visiting.push((to, 0));
                    } else if open[to] {
                        lowest[node] = lowest[node].min(order[to]);
                    }
                    continue;
                }
                if let Some(&(from, _)) = visiting.last() {
                    lowest[from] = lowest[from].min(lowest[node]);
                }
                if lowest[node] != order[node] {
                    continue;
                }
                let first = path.iter().rposition(|&n| n == node).unwrap_or(0);
                let cycle = path.split_off(first);
                let mut own = 0u32;
                let mut beyond = 0u32;
                for &member in &cycle {
                    open[member] = false;
                    own = own.saturating_add(self.own[member]);
                    for &to in &self.leads_to[member] {
                        // Zero for a member, whose total is not known yet.
                        beyond = beyond.max(total[to]);
                    }
                }
                for member in cycle {
                    total[member] = own.saturating_add(beyond);
                }
            }
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(own: &[u32], edges: &[(usize, usize)]) -> Vec<u32> {
        let mut graph = Graph::default();
        for &cost in own {
            let node = graph.node();
            graph.own[node] = cost;
        }
        for &(from, to) in edges {
            graph.leads_to[from].push(to);
        }
        graph.totals()
    }

    #[test]
    fn a_chain_costs_its_most_expensive_path() {
        assert_eq!(
            graph(&[1, 10, 100, 5], &[(0, 1), (1, 2), (0, 3)]),
            [111, 110, 100, 5]
        );
        // Two ways to the same place are not both paid for.
        assert_eq!(
            graph(&[1, 2, 3, 4], &[(0, 1), (0, 2), (1, 3), (2, 3)]),
            [8, 6, 7, 4]
        );
    }

    #[test]
    fn a_cycle_costs_all_of_its_members_once() {
        assert_eq!(
            graph(&[1, 2, 4, 8], &[(0, 1), (1, 2), (2, 1), (2, 3)]),
            [15, 14, 14, 8]
        );
        assert_eq!(graph(&[3], &[(0, 0)]), [3]);
    }

    #[test]
    fn a_very_long_chain_does_not_recurse() {
        let edges: Vec<_> = (0..200_000).map(|i| (i, i + 1)).collect();
        assert_eq!(graph(&vec![1; 200_001], &edges)[0], 200_001);
    }

    #[test]
    fn only_what_nests_is_counted() {
        assert_eq!(
            own_cost("SELECT a, b, 'x', ?1 FROM t"),
            PER_SELECT + PER_OPERATOR
        );
        let rows = format!("INSERT INTO t VALUES {}", vec!["(1, 'a')"; 5000].join(","));
        assert!(check_text(&rows).is_ok());
        let script = "INSERT INTO t SELECT 1;\n".repeat(20_000);
        assert!(check_text(&script).is_ok());
        assert!(check_text(&format!("SELECT 1{}", " UNION ALL SELECT 1".repeat(1000))).is_ok());
        assert!(check_text(&format!("SELECT 1{}", " UNION ALL SELECT 1".repeat(5000))).is_err());
    }

    #[test]
    fn a_name_is_found_however_it_is_written() {
        let mut found = Vec::new();
        names(
            "SELECT \"My \"\"View\"\"\", `B`, 'c' FROM é.Key -- d",
            |name| {
                found.push(name.to_string());
            },
        );
        assert_eq!(
            found,
            ["select", "my \"view\"", "b", "c", "from", "é", "key"]
        );
    }
}
