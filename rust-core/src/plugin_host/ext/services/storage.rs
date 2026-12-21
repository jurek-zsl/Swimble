//! `swimble.storage` — Per-plugin persistent key-value store.
//!
//! # Contract
//! * Needs `SWIMBLE_CAP_STORAGE`. Keys are 1..=256 bytes of UTF-8 (else
//!   `SWIMBLE_INVALID_ARG`), values ≤ 1 MiB (else `SWIMBLE_TOO_LARGE`).
//!   Per-plugin quotas: [`MAX_KEYS`] keys (`SWIMBLE_BUSY` for a new key
//!   beyond it) and [`MAX_TOTAL_BYTES`] of values (`SWIMBLE_TOO_LARGE`).
//! * Backed by files under [`storage_dir`]: one file per key, named by the
//!   SHA-256 of the key (hex; a hex-encoded 256-byte key would exceed file
//!   name limits), containing `u32 LE key length | key | value`. Files are
//!   written atomically (temp file + fsync + rename) so `kv_set` is durable
//!   on return. `kv_list` returns a sorted JSON array of keys with a prefix.
//! * Calls do blocking local file I/O on the caller's thread (never network,
//!   never plugin-main); writes of one plugin are serialized.

use super::core::{plugin_data_dir, str_arg, write_atomic};
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::{ffi_status_buf, ffi_status_cap, write_buf, HostInstance};
use crate::plugin_host::HostError;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_STORAGE;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_STORAGE_VERSION;
/// `SWIMBLE_STORAGE_KEY_MAX`.
pub const MAX_KEY: usize = SWIMBLE_STORAGE_KEY_MAX;
/// `SWIMBLE_STORAGE_VALUE_MAX`.
pub const MAX_VALUE: usize = SWIMBLE_STORAGE_VALUE_MAX;
/// Keys per plugin.
pub const MAX_KEYS: usize = 4096;
/// Sum of value sizes per plugin.
pub const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

static VTABLE: SwimbleStorageV1 = SwimbleStorageV1 {
    struct_size: struct_size_of::<SwimbleStorageV1>(),
    kv_get: Some(kv_get),
    kv_set: Some(kv_set),
    kv_delete: Some(kv_delete),
    kv_list: Some(kv_list),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleStorageV1> {
    Some(&VTABLE)
}

/// Directory holding a plugin's key-value files (`<data>/PluginData/<key>/kv`),
/// created if missing.
pub fn storage_dir(plugin_key: &str) -> Result<PathBuf, HostError> {
    let dir = plugin_data_dir(plugin_key)?.join("kv");
    std::fs::create_dir_all(&dir).map_err(|e| HostError::Io(format!("{}: {e}", dir.display())))?;
    Ok(dir)
}

/// Per-plugin store state: serializes writes and caches usage.
#[derive(Default)]
struct Usage {
    /// `(keys, value bytes)` once scanned.
    totals: Option<(usize, u64)>,
}

fn store_lock(plugin_key: &str) -> Arc<Mutex<Usage>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<Usage>>>>> = OnceLock::new();
    let mut map = LOCKS.get_or_init(Default::default).lock();
    Arc::clone(map.entry(plugin_key.to_string()).or_default())
}

fn file_name(key: &str) -> String {
    Sha256::digest(key.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn is_entry_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

fn io_err(p: &Path, e: std::io::Error) -> HostError {
    HostError::Io(format!("{}: {e}", p.display()))
}

/// Read the key stored in an entry file (header only).
fn read_key(path: &Path) -> Result<String, HostError> {
    let mut f = std::fs::File::open(path).map_err(|e| io_err(path, e))?;
    let mut len = [0u8; 4];
    f.read_exact(&mut len).map_err(|e| io_err(path, e))?;
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > MAX_KEY {
        return Err(HostError::Io(format!("{}: corrupt header", path.display())));
    }
    let mut key = vec![0u8; len];
    f.read_exact(&mut key).map_err(|e| io_err(path, e))?;
    String::from_utf8(key).map_err(|_| HostError::Io(format!("{}: corrupt key", path.display())))
}

/// Value of `key`, or `None` if absent (or the file belongs to another key).
fn read_value(dir: &Path, key: &str) -> Result<Option<Vec<u8>>, HostError> {
    let path = dir.join(file_name(key));
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_err(&path, e)),
    };
    if bytes.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if bytes.len() < 4 + len || &bytes[4..4 + len] != key.as_bytes() {
        return Ok(None);
    }
    Ok(Some(bytes[4 + len..].to_vec()))
}

/// Size of the value stored in an entry file.
fn value_size(path: &Path) -> Option<u64> {
    let meta = std::fs::metadata(path).ok()?;
    let mut f = std::fs::File::open(path).ok()?;
    let mut len = [0u8; 4];
    f.read_exact(&mut len).ok()?;
    meta.len()
        .checked_sub(4 + u64::from(u32::from_le_bytes(len)))
}

fn scan(dir: &Path) -> Result<(usize, u64), HostError> {
    let mut keys = 0;
    let mut bytes = 0;
    for e in std::fs::read_dir(dir).map_err(|e| io_err(dir, e))? {
        let Ok(e) = e else { continue };
        let name = e.file_name();
        if !is_entry_name(&name.to_string_lossy()) {
            continue;
        }
        if let Some(sz) = value_size(&e.path()) {
            keys += 1;
            bytes += sz;
        }
    }
    Ok((keys, bytes))
}

fn validate_key(key: SwimbleStr) -> Result<String, i32> {
    if key.len == 0 || key.len > MAX_KEY {
        return Err(SWIMBLE_INVALID_ARG);
    }
    // SAFETY: caller passes a valid SwimbleStr (ABI contract).
    unsafe { str_arg(key) }.map(str::to_string)
}

/// Store `value` under `key` for `plugin_key` (quota-checked).
pub fn set(plugin_key: &str, key: &str, value: &[u8]) -> Result<(), HostError> {
    if key.is_empty() || key.len() > MAX_KEY {
        return Err(HostError::InvalidArgument("key length".into()));
    }
    if value.len() > MAX_VALUE {
        return Err(HostError::TooLarge);
    }
    let dir = storage_dir(plugin_key)?;
    let lock = store_lock(plugin_key);
    let mut usage = lock.lock();
    let (keys, bytes) = match usage.totals {
        Some(t) => t,
        None => scan(&dir)?,
    };
    let path = dir.join(file_name(key));
    let old = if path.exists() {
        value_size(&path)
    } else {
        None
    };
    let new_keys = keys + usize::from(old.is_none());
    let new_bytes = bytes - old.unwrap_or(0).min(bytes) + value.len() as u64;
    if new_keys > MAX_KEYS {
        usage.totals = Some((keys, bytes));
        return Err(HostError::Busy);
    }
    if new_bytes > MAX_TOTAL_BYTES {
        usage.totals = Some((keys, bytes));
        return Err(HostError::TooLarge);
    }
    let mut file = Vec::with_capacity(4 + key.len() + value.len());
    file.extend_from_slice(&(key.len() as u32).to_le_bytes());
    file.extend_from_slice(key.as_bytes());
    file.extend_from_slice(value);
    match write_atomic(&path, &file) {
        Ok(()) => {
            usage.totals = Some((new_keys, new_bytes));
            Ok(())
        }
        Err(e) => {
            usage.totals = None;
            Err(e)
        }
    }
}

/// Value of `key` for `plugin_key`.
pub fn get(plugin_key: &str, key: &str) -> Result<Option<Vec<u8>>, HostError> {
    read_value(&storage_dir(plugin_key)?, key)
}

/// Delete `key` (missing keys are fine).
pub fn delete(plugin_key: &str, key: &str) -> Result<(), HostError> {
    let dir = storage_dir(plugin_key)?;
    let lock = store_lock(plugin_key);
    let mut usage = lock.lock();
    let path = dir.join(file_name(key));
    if read_value(&dir, key)?.is_none() {
        return Ok(());
    }
    let size = value_size(&path);
    match std::fs::remove_file(&path) {
        Ok(()) => {
            if let (Some((k, b)), Some(sz)) = (usage.totals, size) {
                usage.totals = Some((k.saturating_sub(1), b.saturating_sub(sz)));
            } else {
                usage.totals = None;
            }
            if let Ok(d) = std::fs::File::open(&dir) {
                let _ = d.sync_all();
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_err(&path, e)),
    }
}

/// Sorted keys of `plugin_key` starting with `prefix`.
pub fn list(plugin_key: &str, prefix: &str) -> Result<Vec<String>, HostError> {
    let dir = storage_dir(plugin_key)?;
    let mut keys = Vec::new();
    for e in std::fs::read_dir(&dir).map_err(|e| io_err(&dir, e))? {
        let Ok(e) = e else { continue };
        if !is_entry_name(&e.file_name().to_string_lossy()) {
            continue;
        }
        if let Ok(k) = read_key(&e.path()) {
            if k.starts_with(prefix) && file_name(&k) == e.file_name().to_string_lossy() {
                keys.push(k);
            }
        }
    }
    keys.sort();
    Ok(keys)
}

fn plugin_key(inst: &HostInstance) -> &str {
    &inst.plugin_key
}

unsafe extern "C" fn kv_get(
    host: HostPtr,
    key: SwimbleStr,
    out_value: *mut SwimbleBuf,
) -> swimble_status_t {
    ffi_status_buf(host, SWIMBLE_CAP_STORAGE, out_value, |inst, out| {
        let key = match validate_key(key) {
            Ok(k) => k,
            Err(e) => return e,
        };
        match get(plugin_key(inst), &key) {
            Ok(Some(v)) => write_buf(out, &v),
            Ok(None) => SWIMBLE_NOT_FOUND,
            Err(e) => e.to_swimble(),
        }
    })
}

unsafe extern "C" fn kv_set(
    host: HostPtr,
    key: SwimbleStr,
    value: *const u8,
    value_len: usize,
) -> swimble_status_t {
    ffi_status_cap(host, SWIMBLE_CAP_STORAGE, |inst| {
        let key = match validate_key(key) {
            Ok(k) => k,
            Err(e) => return e,
        };
        if value_len > MAX_VALUE {
            return SWIMBLE_TOO_LARGE;
        }
        if value.is_null() && value_len > 0 {
            return SWIMBLE_INVALID_ARG;
        }
        let bytes: &[u8] = if value_len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(value, value_len)
        };
        match set(plugin_key(inst), &key, bytes) {
            Ok(()) => SWIMBLE_OK,
            Err(e) => e.to_swimble(),
        }
    })
}

unsafe extern "C" fn kv_delete(host: HostPtr, key: SwimbleStr) -> swimble_status_t {
    ffi_status_cap(host, SWIMBLE_CAP_STORAGE, |inst| {
        let key = match validate_key(key) {
            Ok(k) => k,
            Err(e) => return e,
        };
        match delete(plugin_key(inst), &key) {
            Ok(()) => SWIMBLE_OK,
            Err(e) => e.to_swimble(),
        }
    })
}

unsafe extern "C" fn kv_list(
    host: HostPtr,
    prefix: SwimbleStr,
    out_json: *mut SwimbleBuf,
) -> swimble_status_t {
    ffi_status_buf(host, SWIMBLE_CAP_STORAGE, out_json, |inst, out| {
        if prefix.len > MAX_KEY {
            return SWIMBLE_INVALID_ARG;
        }
        let prefix = match str_arg(prefix) {
            Ok(p) => p,
            Err(e) => return e,
        };
        match list(plugin_key(inst), prefix) {
            Ok(keys) => write_buf(
                out,
                serde_json::to_string(&keys).unwrap_or_default().as_bytes(),
            ),
            Err(e) => e.to_swimble(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::ext::new_instance;
    use crate::plugin_host::ext::services::core::tests::{buf_string, test_root};
    use crate::plugin_host::ids::PluginId;

    fn vt() -> &'static SwimbleStorageV1 {
        vtable().unwrap()
    }

    #[test]
    fn roundtrip_through_vtable() {
        let root = test_root();
        let inst = new_instance(PluginId(9400), "kv-rt", SWIMBLE_CAP_STORAGE);
        let h = inst.as_host_ptr();
        let (get, set, del, list) = (
            vt().kv_get.unwrap(),
            vt().kv_set.unwrap(),
            vt().kv_delete.unwrap(),
            vt().kv_list.unwrap(),
        );
        let mut b = SwimbleBuf::ZERO;
        let k = SwimbleStr::new("alpha");
        assert_eq!(unsafe { get(h, k, &mut b) }, SWIMBLE_NOT_FOUND);
        assert!(b.ptr.is_null());
        assert_eq!(unsafe { set(h, k, b"one".as_ptr(), 3) }, SWIMBLE_OK);
        assert_eq!(unsafe { set(h, k, b"two!".as_ptr(), 4) }, SWIMBLE_OK);
        assert_eq!(unsafe { get(h, k, &mut b) }, SWIMBLE_OK);
        assert_eq!(buf_string(&mut b), "two!");
        // Binary + empty values.
        let bin = [0u8, 255, 0, 7];
        assert_eq!(
            unsafe { set(h, SwimbleStr::new("alps/bin"), bin.as_ptr(), 4) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { set(h, SwimbleStr::new("beta"), std::ptr::null(), 0) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { get(h, SwimbleStr::new("beta"), &mut b) },
            SWIMBLE_OK
        );
        assert_eq!(b.len, 0);
        unsafe { crate::plugin_host::ext::release_buf(&mut b) };
        assert_eq!(
            unsafe { get(h, SwimbleStr::new("alps/bin"), &mut b) },
            SWIMBLE_OK
        );
        assert_eq!(unsafe { std::slice::from_raw_parts(b.ptr, b.len) }, &bin);
        unsafe { crate::plugin_host::ext::release_buf(&mut b) };

        assert_eq!(
            unsafe { list(h, SwimbleStr::new("al"), &mut b) },
            SWIMBLE_OK
        );
        assert_eq!(buf_string(&mut b), r#"["alpha","alps/bin"]"#);
        assert_eq!(unsafe { list(h, SwimbleStr::EMPTY, &mut b) }, SWIMBLE_OK);
        assert_eq!(buf_string(&mut b), r#"["alpha","alps/bin","beta"]"#);

        assert_eq!(unsafe { del(h, k) }, SWIMBLE_OK);
        assert_eq!(unsafe { del(h, k) }, SWIMBLE_OK);
        assert_eq!(unsafe { get(h, k, &mut b) }, SWIMBLE_NOT_FOUND);
        // Persisted on disk, temp files ignored.
        let dir = root.join("kv-rt").join("kv");
        std::fs::write(dir.join(".tmp-junk"), b"x").unwrap();
        assert_eq!(super::list("kv-rt", "").unwrap(), vec!["alps/bin", "beta"]);
        // Survives a fresh lookup (no in-memory cache for values).
        assert_eq!(super::get("kv-rt", "beta").unwrap(), Some(vec![]));
    }

    #[test]
    fn limits_and_errors() {
        test_root();
        let inst = new_instance(PluginId(9401), "kv-lim", SWIMBLE_CAP_STORAGE);
        let h = inst.as_host_ptr();
        let set = vt().kv_set.unwrap();
        let get = vt().kv_get.unwrap();
        let long_key = "k".repeat(MAX_KEY);
        assert_eq!(
            unsafe { set(h, SwimbleStr::new(&long_key), b"v".as_ptr(), 1) },
            SWIMBLE_OK
        );
        assert_eq!(super::list("kv-lim", "").unwrap(), vec![long_key.clone()]);
        let too_long = "k".repeat(MAX_KEY + 1);
        assert_eq!(
            unsafe { set(h, SwimbleStr::new(&too_long), b"v".as_ptr(), 1) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            unsafe { set(h, SwimbleStr::EMPTY, b"v".as_ptr(), 1) },
            SWIMBLE_INVALID_ARG
        );
        let bad = [0xffu8];
        let bad = SwimbleStr {
            ptr: bad.as_ptr().cast(),
            len: 1,
        };
        assert_eq!(
            unsafe { set(h, bad, b"v".as_ptr(), 1) },
            SWIMBLE_INVALID_ARG
        );
        // Too large is reported before the pointer is read.
        assert_eq!(
            unsafe { set(h, SwimbleStr::new("big"), std::ptr::null(), MAX_VALUE + 1) },
            SWIMBLE_TOO_LARGE
        );
        assert_eq!(
            unsafe { set(h, SwimbleStr::new("nul"), std::ptr::null(), 3) },
            SWIMBLE_INVALID_ARG
        );
        let max = vec![1u8; MAX_VALUE];
        assert_eq!(
            unsafe { set(h, SwimbleStr::new("max"), max.as_ptr(), MAX_VALUE) },
            SWIMBLE_OK
        );
        let mut b = SwimbleBuf::ZERO;
        assert_eq!(
            unsafe { get(h, SwimbleStr::new("x"), std::ptr::null_mut()) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(unsafe { get(h, bad, &mut b) }, SWIMBLE_INVALID_ARG);

        // Capability.
        let no = new_instance(PluginId(9402), "kv-lim", 0);
        assert_eq!(
            unsafe { set(no.as_host_ptr(), SwimbleStr::new("a"), b"v".as_ptr(), 1) },
            SWIMBLE_DENIED
        );
        assert_eq!(
            unsafe { get(no.as_host_ptr(), SwimbleStr::new("a"), &mut b) },
            SWIMBLE_DENIED
        );
    }

    #[test]
    fn quota_accounting() {
        test_root();
        let key = "kv-quota";
        // Fill close to the byte quota with few big values.
        let chunk = vec![0u8; MAX_VALUE];
        let n = (MAX_TOTAL_BYTES / MAX_VALUE as u64) as usize;
        for i in 0..n {
            set(key, &format!("k{i}"), &chunk).unwrap();
        }
        assert_eq!(set(key, "one-more", b"x"), Err(HostError::TooLarge));
        // Overwriting an existing key with the same size is fine.
        set(key, "k0", &chunk).unwrap();
        delete(key, "k1").unwrap();
        set(key, "one-more", b"x").unwrap();
        // Usage survives a rescan (cache dropped).
        store_lock(key).lock().totals = None;
        assert_eq!(set(key, "two-more", &chunk), Err(HostError::TooLarge));
        for i in 0..n {
            delete(key, &format!("k{i}")).unwrap();
        }
        assert_eq!(list(key, "").unwrap(), vec!["one-more"]);
    }
}
