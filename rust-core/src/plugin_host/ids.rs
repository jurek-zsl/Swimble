//! Never-reused plugin IDs.
//!
//! Mumble hands each loaded plugin a `mumble_plugin_id_t` in `mumble_init` and
//! every API call carries it. A plugin that is disabled and enabled again gets a
//! *new* id, so stale ids held by a plugin's leftover threads are rejected with
//! `MUMBLE_EC_INVALID_PLUGIN_ID` instead of being attributed to someone else.

use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};

/// A Mumble plugin id. `0` is never handed out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PluginId(pub u32);

impl PluginId {
    /// Raw value as passed over the C ABI.
    pub const fn raw(self) -> u32 {
        self.0
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// Monotonic id allocator. Ids start at 1 and are never reused; when the
/// 32-bit space is exhausted allocation fails instead of wrapping.
#[derive(Debug)]
pub struct IdAllocator {
    next: AtomicU32,
}

impl IdAllocator {
    /// A fresh allocator whose first id is 1.
    pub const fn new() -> Self {
        Self::starting_at(1)
    }

    /// An allocator whose first id is `first` (tests use this to probe overflow).
    pub const fn starting_at(first: u32) -> Self {
        Self {
            next: AtomicU32::new(first),
        }
    }

    /// Allocate the next id, or `None` once the id space is exhausted.
    pub fn allocate(&self) -> Option<PluginId> {
        self.next
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                if n == 0 {
                    None
                } else {
                    Some(n.wrapping_add(1))
                }
            })
            .ok()
            .map(PluginId)
    }
}

impl Default for IdAllocator {
    fn default() -> Self {
        Self::new()
    }
}

static GLOBAL: IdAllocator = IdAllocator::new();

/// Allocate a process-wide unique plugin id.
pub fn next_plugin_id() -> Option<PluginId> {
    GLOBAL.allocate()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;

    #[test]
    fn ids_are_unique_and_never_zero() {
        let alloc = Arc::new(IdAllocator::new());
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let a = Arc::clone(&alloc);
                std::thread::spawn(move || {
                    (0..1000).map(|_| a.allocate().unwrap()).collect::<Vec<_>>()
                })
            })
            .collect();
        let mut seen = HashSet::new();
        for h in handles {
            for id in h.join().unwrap() {
                assert_ne!(id.raw(), 0);
                assert!(seen.insert(id), "id {id} reused");
            }
        }
        assert_eq!(seen.len(), 8000);
    }

    #[test]
    fn exhaustion_does_not_wrap() {
        let alloc = IdAllocator::starting_at(u32::MAX - 1);
        assert_eq!(alloc.allocate(), Some(PluginId(u32::MAX - 1)));
        assert_eq!(alloc.allocate(), Some(PluginId(u32::MAX)));
        assert_eq!(alloc.allocate(), None);
        assert_eq!(alloc.allocate(), None);
    }

    #[test]
    fn global_ids_increase() {
        let a = next_plugin_id().unwrap();
        let b = next_plugin_id().unwrap();
        assert!(b > a);
    }
}
