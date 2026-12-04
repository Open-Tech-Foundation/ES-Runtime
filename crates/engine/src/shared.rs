//! Shared memory in transit: the `SharedArrayBuffer`s a structured-clone
//! message refers to, owned by that message (D269).
//!
//! A `SharedArrayBuffer` cannot travel inside the serialized bytes — sharing
//! the allocation is the point — so a message that carries any is written as
//!
//! ```text
//! [PREFIX (4)] [key (16)] [V8 structured-clone bytes, SAB ids = indices]
//! ```
//!
//! and the buffers wait in a process-wide table under `key`. A message with no
//! shared memory is V8's bytes alone, which start with `0xFF`, so the two never
//! collide and a durable value written before this format still reads.
//!
//! **Who keeps an entry alive.** A [`Hold`]: one per live copy of the message —
//! the `Uint8Array` `__structuredSerialize` returns, a message queued in a
//! transport, a `Uint8Array` a receive op hands back to JS. The entry goes when
//! the last hold does, so a message dropped undelivered (its worker terminated,
//! its port closed) frees its buffers with it, and a message delivered to many
//! receivers (`BroadcastChannel`) gives every one of them the memory.
//!
//! **Why the key is random.** The bytes name the entry, and guest code can
//! build bytes. A sequential id let a hand-written blob claim another agent's
//! in-flight buffer; 128 random bits cannot be guessed.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Marks a message that carries shared memory. V8's own bytes start with its
/// version tag, `0xFF`, so a leading `0x00` cannot be one.
const PREFIX: [u8; 4] = [0x00, b'S', b'A', b'B'];
/// Length of the per-message key.
const KEY_LEN: usize = 16;
/// Length of the whole header in front of V8's bytes.
pub(crate) const HEADER_LEN: usize = PREFIX.len() + KEY_LEN;

type Key = [u8; KEY_LEN];

/// A `SharedArrayBuffer`'s backing store, held across threads.
#[derive(Clone)]
pub(crate) struct SharedBuffer(pub(crate) v8::SharedRef<v8::BackingStore>);

// SAFETY: a `SharedArrayBuffer` backing store is the one V8 allocation designed
// to be reached from several isolates on several threads at once — that is what
// makes `SharedArrayBuffer` and `Atomics` work, and V8 hands the same
// `BackingStore` to every isolate that shares one. The handle is a C++
// `shared_ptr`, whose control block is atomically refcounted, so cloning and
// dropping it from another thread is exactly the operation the type is built
// for. `BackingStore` itself is already `Send` in these bindings; only the
// `SharedRef` wrapper lacks the impl, because it is generic over shared types
// that are not all thread-safe.
//
// The bytes are guest-visible shared memory either way: races over them are
// what `Atomics` exists to arbitrate, and are the guest's to resolve, not a
// memory-safety property of this table.
unsafe impl Send for SharedBuffer {}
// SAFETY: as above — `&SharedRef` is only ever used to clone it, and the
// refcount is atomic.
unsafe impl Sync for SharedBuffer {}

struct Entry {
    buffers: Vec<SharedBuffer>,
    holds: usize,
}

fn table() -> &'static Mutex<HashMap<Key, Entry>> {
    static TABLE: OnceLock<Mutex<HashMap<Key, Entry>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock() -> std::sync::MutexGuard<'static, HashMap<Key, Entry>> {
    // A panic while holding the lock leaves the map consistent (every update
    // is a single insert/remove/counter step), so a poisoned lock is usable.
    table()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Keeps one message's shared memory alive while it exists.
pub struct Hold(Key);

impl Drop for Hold {
    fn drop(&mut self) {
        let mut table = lock();
        if let Some(entry) = table.get_mut(&self.0) {
            entry.holds -= 1;
            if entry.holds == 0 {
                table.remove(&self.0);
            }
        }
    }
}

/// Registers `buffers` under a fresh key and returns the header to put in front
/// of the V8 bytes, with the first hold on it.
pub(crate) fn register(buffers: Vec<SharedBuffer>) -> Option<(Vec<u8>, Hold)> {
    let mut key = [0u8; KEY_LEN];
    getrandom::fill(&mut key).ok()?;
    let mut table = lock();
    if table.contains_key(&key) {
        return None;
    }
    table.insert(key, Entry { buffers, holds: 1 });
    let mut header = Vec::with_capacity(HEADER_LEN);
    header.extend_from_slice(&PREFIX);
    header.extend_from_slice(&key);
    Some((header, Hold(key)))
}

/// The key a message's header names, if it has one.
fn key_of(bytes: &[u8]) -> Option<Key> {
    if bytes.len() < HEADER_LEN || bytes[..PREFIX.len()] != PREFIX {
        return None;
    }
    bytes[PREFIX.len()..HEADER_LEN].try_into().ok()
}

/// Whether `bytes` carry the shared-memory header (live or not).
pub(crate) fn has_header(bytes: &[u8]) -> bool {
    bytes.len() >= HEADER_LEN && bytes[..PREFIX.len()] == PREFIX
}

/// A new hold on the entry `bytes` name. `None` for bytes without shared
/// memory, or naming no live entry — a forged or stale header.
pub fn hold(bytes: &[u8]) -> Option<Hold> {
    let key = key_of(bytes)?;
    let mut table = lock();
    let entry = table.get_mut(&key)?;
    entry.holds += 1;
    Some(Hold(key))
}

/// The buffers the entry `bytes` name, for deserializing. Cloned, not taken:
/// every live copy of the message reads the same memory.
pub(crate) fn buffers(bytes: &[u8]) -> Option<Vec<SharedBuffer>> {
    let key = key_of(bytes)?;
    lock().get(&key).map(|entry| entry.buffers.clone())
}

/// What a transport carries beside a message's bytes to keep its shared memory
/// alive: `None` when the message has none.
pub fn keep(bytes: &[u8]) -> Option<Arc<dyn Any + Send + Sync>> {
    hold(bytes).map(|hold| Arc::new(hold) as Arc<dyn Any + Send + Sync>)
}

thread_local! {
    /// Holds a receive op handed over with its result, waiting for that
    /// result to become a JS `Uint8Array` (which takes a hold of its own).
    /// The op's future ends — and drops its copy — before the result is
    /// converted, so without this the last hold could go in between.
    static PINNED: RefCell<Vec<(Key, Arc<dyn Any + Send + Sync>)>> =
        const { RefCell::new(Vec::new()) };
}

/// Keeps `keep` alive on this thread until the bytes it belongs to reach JS.
pub fn pin(bytes: &[u8], keep: Option<Arc<dyn Any + Send + Sync>>) {
    if let (Some(key), Some(keep)) = (key_of(bytes), keep) {
        PINNED.with(|pinned| pinned.borrow_mut().push((key, keep)));
    }
}

/// Releases one pin for the entry `bytes` name: the JS copy now holds it.
pub(crate) fn unpin(bytes: &[u8]) {
    let Some(key) = key_of(bytes) else { return };
    PINNED.with(|pinned| {
        let mut pinned = pinned.borrow_mut();
        if let Some(index) = pinned.iter().position(|(pinned, _)| *pinned == key) {
            pinned.swap_remove(index);
        }
    });
}

/// Bytes plus the hold that keeps their shared memory alive, as one owner for
/// a JS `ArrayBuffer`'s backing store: the hold goes when the buffer is
/// collected.
pub(crate) struct HeldBytes {
    pub(crate) bytes: Vec<u8>,
    pub(crate) _hold: Hold,
}

impl AsMut<[u8]> for HeldBytes {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
}

/// How many messages' shared memory is held right now. For tests.
pub fn live_entries() -> usize {
    lock().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_never_starts_like_v8_bytes() {
        assert_ne!(PREFIX[0], 0xFF);
        assert!(!has_header(&[0xFF, 0x0F, 0x00]));
        assert!(key_of(&PREFIX).is_none(), "a header without its key");
    }

    #[test]
    fn the_buffers_go_when_the_last_copy_of_the_message_does() {
        let (header, first) = register(Vec::new()).expect("register");
        let key = key_of(&header).expect("key");
        let queued = keep(&header).expect("a second hold");
        drop(first);
        assert!(lock().contains_key(&key), "a queued copy keeps it");
        pin(&header, Some(queued));
        assert!(lock().contains_key(&key), "a pinned delivery keeps it");
        let js = hold(&header).expect("the JS copy's hold");
        unpin(&header);
        assert!(lock().contains_key(&key), "the JS copy keeps it");
        drop(js);
        assert!(!lock().contains_key(&key), "no copy left, no entry");
        assert!(hold(&header).is_none(), "a stale header holds nothing");
    }

    #[test]
    fn a_forged_key_holds_nothing() {
        let mut bytes = PREFIX.to_vec();
        bytes.extend_from_slice(&[7u8; KEY_LEN]);
        assert!(hold(&bytes).is_none());
        assert!(buffers(&bytes).is_none());
        assert!(keep(&bytes).is_none());
    }
}
