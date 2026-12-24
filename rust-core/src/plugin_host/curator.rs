//! Memory curator for Mumble API results.
//!
//! Mumble API functions that return strings or arrays (`getUserName`,
//! `getAllUsers`, ...) hand the plugin memory it must later return through
//! `freeMemory`. The curator allocates that memory with `libc::malloc` (so a
//! plugin that wrongly calls `free` does not corrupt the Rust allocator),
//! remembers which plugin and which API function produced each pointer, and
//! frees it again on `freeMemory`.
//!
//! * `freeMemory` with an unknown pointer returns `MUMBLE_EC_POINTER_NOT_FOUND`
//!   (1), exactly as upstream.
//! * When a plugin is shut down, [`Curator::release_plugin`] reports every
//!   allocation it never freed. The memory itself is intentionally *leaked*,
//!   not freed: plugins are never unloaded and stray plugin threads may still
//!   read it.

use super::ids::PluginId;
use super::mumble_ffi::ErrorCode;
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_char;

#[derive(Debug, Clone, Copy)]
struct Allocation {
    plugin: PluginId,
    function: &'static str,
    bytes: usize,
}

/// Summary of allocations a plugin never freed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeakReport {
    /// Number of leaked allocations.
    pub count: usize,
    /// Total leaked bytes.
    pub bytes: usize,
    /// Leaked allocation count per API function name.
    pub by_function: BTreeMap<&'static str, usize>,
}

impl LeakReport {
    /// True when nothing leaked.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

/// Tracks every pointer handed to plugins. Thread-safe.
#[derive(Default)]
pub struct Curator {
    entries: Mutex<HashMap<usize, Allocation>>,
}

impl Curator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Copy `s` into a NUL-terminated `malloc` buffer owned by `plugin`.
    /// Interior NULs truncate the string as C would see it. Returns NULL if
    /// `malloc` fails.
    pub fn alloc_cstring(
        &self,
        plugin: PluginId,
        function: &'static str,
        s: &str,
    ) -> *const c_char {
        let bytes = s.as_bytes();
        let bytes = &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())];
        // SAFETY: we allocate len+1 bytes and write exactly that many.
        unsafe {
            let ptr = libc::malloc(bytes.len() + 1).cast::<u8>();
            if ptr.is_null() {
                return std::ptr::null();
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            *ptr.add(bytes.len()) = 0;
            self.track(ptr as usize, plugin, function, bytes.len() + 1);
            ptr.cast()
        }
    }

    /// Copy `items` into a `malloc` array owned by `plugin`. An empty slice
    /// still yields a valid (1-byte) allocation, matching Mumble, which always
    /// hands out a pointer that must be freed. Returns NULL if `malloc` fails.
    pub fn alloc_array<T: Copy>(
        &self,
        plugin: PluginId,
        function: &'static str,
        items: &[T],
    ) -> *mut T {
        let bytes = std::mem::size_of_val(items).max(1);
        // SAFETY: malloc returns memory aligned for any fundamental type and we
        // copy exactly `items.len()` elements into it.
        unsafe {
            let ptr = libc::malloc(bytes).cast::<T>();
            if ptr.is_null() {
                return std::ptr::null_mut();
            }
            std::ptr::copy_nonoverlapping(items.as_ptr(), ptr, items.len());
            self.track(ptr as usize, plugin, function, bytes);
            ptr
        }
    }

    fn track(&self, addr: usize, plugin: PluginId, function: &'static str, bytes: usize) {
        self.entries.lock().insert(
            addr,
            Allocation {
                plugin,
                function,
                bytes,
            },
        );
    }

    /// `freeMemory`: free a pointer previously handed out. Returns
    /// `MUMBLE_EC_OK`, or `MUMBLE_EC_POINTER_NOT_FOUND` for unknown/NULL
    /// pointers (including double frees).
    pub fn free(&self, ptr: *const std::ffi::c_void) -> i32 {
        if ptr.is_null() {
            return ErrorCode::POINTER_NOT_FOUND;
        }
        let removed = self.entries.lock().remove(&(ptr as usize));
        match removed {
            Some(_) => {
                // SAFETY: the pointer came from libc::malloc in this module and
                // was just removed from the table, so it is freed exactly once.
                unsafe { libc::free(ptr as *mut libc::c_void) };
                ErrorCode::OK
            }
            None => ErrorCode::POINTER_NOT_FOUND,
        }
    }

    /// Whether `ptr` is currently tracked.
    pub fn contains(&self, ptr: *const std::ffi::c_void) -> bool {
        self.entries.lock().contains_key(&(ptr as usize))
    }

    /// Number of live allocations owned by `plugin`.
    pub fn outstanding(&self, plugin: PluginId) -> usize {
        self.entries
            .lock()
            .values()
            .filter(|a| a.plugin == plugin)
            .count()
    }

    /// Forget every allocation of `plugin` and report them as leaks. The memory
    /// is deliberately not freed (see the module docs). Logs a warning when
    /// anything leaked.
    pub fn release_plugin(&self, plugin: PluginId) -> LeakReport {
        let mut report = LeakReport::default();
        self.entries.lock().retain(|_, a| {
            if a.plugin != plugin {
                return true;
            }
            report.count += 1;
            report.bytes += a.bytes;
            *report.by_function.entry(a.function).or_default() += 1;
            false
        });
        if !report.is_empty() {
            crate::log!(
                "[plugins] plugin {plugin} leaked {} allocation(s), {} byte(s): {:?}",
                report.count,
                report.bytes,
                report.by_function
            );
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    const P1: PluginId = PluginId(1);
    const P2: PluginId = PluginId(2);

    #[test]
    fn strings_roundtrip_and_free() {
        let c = Curator::new();
        let p = c.alloc_cstring(P1, "getUserName", "alice");
        assert_eq!(unsafe { CStr::from_ptr(p) }.to_str().unwrap(), "alice");
        assert!(c.contains(p.cast()));
        assert_eq!(c.free(p.cast()), ErrorCode::OK);
        assert_eq!(c.free(p.cast()), ErrorCode::POINTER_NOT_FOUND);
    }

    #[test]
    fn interior_nul_truncates() {
        let c = Curator::new();
        let p = c.alloc_cstring(P1, "f", "ab\0cd");
        assert_eq!(unsafe { CStr::from_ptr(p) }.to_bytes(), b"ab");
        c.free(p.cast());
    }

    #[test]
    fn arrays_including_empty() {
        let c = Curator::new();
        let p = c.alloc_array(P1, "getAllUsers", &[1u32, 2, 3]);
        assert_eq!(unsafe { std::slice::from_raw_parts(p, 3) }, &[1, 2, 3]);
        let e = c.alloc_array::<u32>(P1, "getAllUsers", &[]);
        assert!(!e.is_null());
        assert_eq!(c.free(p.cast()), ErrorCode::OK);
        assert_eq!(c.free(e.cast()), ErrorCode::OK);
    }

    #[test]
    fn unknown_and_null_pointers() {
        let c = Curator::new();
        let x = 5u32;
        assert_eq!(c.free(std::ptr::null()), ErrorCode::POINTER_NOT_FOUND);
        assert_eq!(
            c.free((&x as *const u32).cast()),
            ErrorCode::POINTER_NOT_FOUND
        );
    }

    #[test]
    fn leak_report_per_plugin() {
        let c = Curator::new();
        let a = c.alloc_cstring(P1, "getUserName", "a");
        let _b = c.alloc_cstring(P1, "getUserName", "bb");
        let _d = c.alloc_array(P1, "getAllChannels", &[0i32]);
        let other = c.alloc_cstring(P2, "getChannelName", "x");
        assert_eq!(c.free(a.cast()), ErrorCode::OK);
        assert_eq!(c.outstanding(P1), 2);
        let report = c.release_plugin(P1);
        assert_eq!(report.count, 2);
        assert_eq!(report.bytes, 3 + 4);
        assert_eq!(report.by_function.get("getUserName"), Some(&1));
        assert_eq!(report.by_function.get("getAllChannels"), Some(&1));
        assert_eq!(c.outstanding(P1), 0);
        assert!(c.contains(other.cast()));
        assert!(c.release_plugin(P1).is_empty());
        assert_eq!(c.free(other.cast()), ErrorCode::OK);
    }
}
