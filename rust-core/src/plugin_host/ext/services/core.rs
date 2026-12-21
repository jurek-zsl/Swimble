//! `swimble.core` — Process-level information and URL opening.
//!
//! # Contract
//! * `get_info` → JSON `{"app_version","abi","bundle_dir","data_dir","plugin_key","plugin_id","platform"}`
//!   via [`info_json`]; `bundle_dir` is the directory of the loaded library
//!   (extracted bundle root for installed `.mumble_plugin`s), `data_dir` is
//!   `<data>/PluginData/<plugin_key>/`, created on first request.
//! * `open_url` needs `SWIMBLE_CAP_OPEN_URL`; only `http`, `https` and
//!   `mailto` (see `ui_tree::is_allowed_url`) are forwarded to
//!   `PluginUiDelegate::open_url`, others are `SWIMBLE_INVALID_ARG`. Without a
//!   delegate (headless) the call is `SWIMBLE_UNSUPPORTED`; a delegate that
//!   reports failure yields `SWIMBLE_INTERNAL`.
//!
//! # Shared helpers for the extension services
//! This module also hosts small helpers the other core services use:
//! [`plugin_data_dir`] (per-plugin writable directory, overridable for tests
//! with [`set_data_root`]), [`loaded_plugin`] (the [`LoadedPlugin`] behind a
//! host instance), [`str_arg`] (borrowed `SwimbleStr` → `&str`), and
//! [`post_event`] (deliver an [`OwnedEvent`] to one plugin on plugin-main),
//! plus [`write_atomic`] (tempfile + fsync + rename).

use crate::plugin_host::dispatcher::plugin_main;
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::ui_tree::is_allowed_url;
use crate::plugin_host::ext::{
    ffi_status_buf, ffi_status_cap, write_buf, HostInstance, OwnedEvent,
};
use crate::plugin_host::ids::PluginId;
use crate::plugin_host::{manager, records, HostError, LoadedPlugin};
use parking_lot::RwLock;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_CORE;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_CORE_VERSION;

/// Longest URL `open_url` accepts.
pub const MAX_URL_LEN: usize = 8192;

static VTABLE: SwimbleCoreV1 = SwimbleCoreV1 {
    struct_size: struct_size_of::<SwimbleCoreV1>(),
    get_info: Some(core_get_info),
    open_url: Some(core_open_url),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleCoreV1> {
    Some(&VTABLE)
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

static DATA_ROOT: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Override the root under which per-plugin data directories live (tests and
/// embedders). `None` restores the default `<data>/PluginData`.
#[doc(hidden)]
pub fn set_data_root(root: Option<PathBuf>) {
    *DATA_ROOT.write() = root;
}

/// Root of all per-plugin data directories (`<data>/PluginData`).
pub fn data_root() -> Result<PathBuf, HostError> {
    if let Some(r) = DATA_ROOT.read().clone() {
        return Ok(r);
    }
    records::default_data_dir()
        .map(|d| d.join("PluginData"))
        .ok_or_else(|| HostError::Io("no data directory".into()))
}

/// A plugin key made safe as a single path component.
pub fn sanitize_key(plugin_key: &str) -> String {
    let mut s: String = plugin_key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() || s.starts_with('.') {
        s.insert(0, '_');
    }
    if s.len() > MAX_KEY_DIR_LEN {
        // Keep distinct keys distinct: a prefix plus a hash of the full key.
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(plugin_key.as_bytes());
        let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
        s.truncate(MAX_KEY_DIR_LEN - 17); // all ASCII, so byte truncation is safe
        s.push('-');
        s.push_str(&hex);
    }
    s
}

/// Longest directory name [`sanitize_key`] produces.
const MAX_KEY_DIR_LEN: usize = 200;

/// `<data>/PluginData/<plugin_key>/`, created if missing.
pub fn plugin_data_dir(plugin_key: &str) -> Result<PathBuf, HostError> {
    let dir = data_root()?.join(sanitize_key(plugin_key));
    std::fs::create_dir_all(&dir).map_err(|e| HostError::Io(format!("{}: {e}", dir.display())))?;
    Ok(dir)
}

/// The loaded plugin behind `instance` (`None` for stand-alone instances or
/// after the plugin left the manager).
pub fn loaded_plugin(instance: &HostInstance) -> Option<Arc<LoadedPlugin>> {
    manager()
        .plugin(instance.plugin_id)
        .filter(|p| p.key == instance.plugin_key)
}

/// Borrow a `SwimbleStr` argument as UTF-8 (`SWIMBLE_INVALID_ARG` otherwise).
///
/// # Safety
/// `s` must satisfy the `SwimbleStr` contract for the duration of the call.
pub unsafe fn str_arg<'a>(s: SwimbleStr) -> Result<&'a str, i32> {
    s.as_str().ok_or(SWIMBLE_INVALID_ARG)
}

/// Deliver `make()`'s event to plugin `id` on plugin-main (if it is still
/// attached when the job runs; `make` returning `None` cancels). Never blocks.
pub fn post_event_with(
    id: PluginId,
    make: impl FnOnce() -> Option<OwnedEvent> + Send + 'static,
) -> Result<(), HostError> {
    post_event_or(id, make, || {})
}

/// Like [`post_event_with`], but runs `absent` (on plugin-main, instead of
/// `make`) when the plugin is no longer attached when the job runs, so
/// producers can clean up state belonging to a detached plugin.
pub fn post_event_or(
    id: PluginId,
    make: impl FnOnce() -> Option<OwnedEvent> + Send + 'static,
    absent: impl FnOnce() + Send + 'static,
) -> Result<(), HostError> {
    plugin_main()
        .post(move || {
            let Some(att) = manager().plugin(id).and_then(|p| p.attachment()) else {
                absent();
                return;
            };
            if let Some(ev) = make() {
                att.deliver(&ev.as_abi());
            }
        })
        .map_err(|_| HostError::Internal("plugin-main stopped".into()))
}

/// Deliver `ev` to plugin `id` on plugin-main. Never blocks.
pub fn post_event(id: PluginId, ev: OwnedEvent) -> Result<(), HostError> {
    post_event_with(id, move || Some(ev))
}

/// Write `bytes` to `path` atomically and durably: temp file in the same
/// directory, fsync, rename, fsync of the directory (best effort).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), HostError> {
    let io = |e: std::io::Error| HostError::Io(format!("{}: {e}", path.display()));
    let dir = path
        .parent()
        .ok_or_else(|| HostError::Io(format!("{}: no parent", path.display())))?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".tmp-")
        .tempfile_in(dir)
        .map_err(io)?;
    tmp.write_all(bytes).map_err(io)?;
    tmp.as_file().sync_all().map_err(io)?;
    tmp.persist(path).map_err(|e| io(e.error))?;
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Status for a `HostError` from a service body.
pub fn status_of(r: Result<(), HostError>) -> swimble_status_t {
    match r {
        Ok(()) => SWIMBLE_OK,
        Err(e) => e.to_swimble(),
    }
}

fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "other"
    }
}

/// Directory the plugin library was loaded from (bundle root if installed).
fn bundle_dir(instance: &HostInstance) -> Option<PathBuf> {
    let from_record = manager()
        .with_records(|s| s.get(&instance.plugin_key).and_then(|r| r.bundle_dir()))
        .ok()
        .flatten();
    from_record
        .or_else(|| loaded_plugin(instance).and_then(|p| p.path.parent().map(Path::to_path_buf)))
}

/// JSON for `get_info`.
pub fn info_json(instance: &HostInstance) -> Result<String, HostError> {
    let data_dir = plugin_data_dir(&instance.plugin_key)?;
    let bundle = bundle_dir(instance)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let v = serde_json::json!({
        "app_version": env!("CARGO_PKG_VERSION"),
        "abi": format!("{}.{}", SWIMBLE_EXT_ABI_MAJOR, SWIMBLE_EXT_ABI_MINOR),
        "host_version": crate::plugin_host::ext::host_version(),
        "bundle_dir": bundle,
        "data_dir": data_dir.to_string_lossy(),
        "plugin_key": instance.plugin_key,
        "plugin_id": instance.plugin_id.raw(),
        "platform": platform(),
    });
    Ok(v.to_string())
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

unsafe extern "C" fn core_get_info(host: HostPtr, out_json: *mut SwimbleBuf) -> swimble_status_t {
    ffi_status_buf(host, 0, out_json, |inst, out| match info_json(inst) {
        Ok(s) => write_buf(out, s.as_bytes()),
        Err(e) => e.to_swimble(),
    })
}

unsafe extern "C" fn core_open_url(host: HostPtr, url: SwimbleStr) -> swimble_status_t {
    ffi_status_cap(host, SWIMBLE_CAP_OPEN_URL, |_| {
        // Length check before touching the pointer.
        if url.len > MAX_URL_LEN {
            return SWIMBLE_INVALID_ARG;
        }
        let url = match str_arg(url) {
            Ok(u) => u.trim(),
            Err(e) => return e,
        };
        if url.is_empty() || url.len() > MAX_URL_LEN || !is_allowed_url(url) {
            return SWIMBLE_INVALID_ARG;
        }
        if url.chars().any(char::is_control) {
            return SWIMBLE_INVALID_ARG;
        }
        let Some(d) = manager().delegate() else {
            return SWIMBLE_UNSUPPORTED;
        };
        if d.open_url(url.to_string()) {
            SWIMBLE_OK
        } else {
            SWIMBLE_INTERNAL
        }
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::plugin_host::ext::{new_instance, release_buf};
    use crate::plugin_host::testing::RecordingDelegate;
    use std::sync::OnceLock;

    /// A process-wide temporary data root for all service tests.
    pub(crate) fn test_root() -> PathBuf {
        static ROOT: OnceLock<PathBuf> = OnceLock::new();
        let root = ROOT
            .get_or_init(|| {
                tempfile::Builder::new()
                    .prefix("swimble-ext-data-")
                    .tempdir()
                    .expect("tempdir")
                    .keep()
            })
            .clone();
        set_data_root(Some(root.clone()));
        root
    }

    pub(crate) fn buf_string(b: &mut SwimbleBuf) -> String {
        let s = unsafe { String::from_utf8_lossy(std::slice::from_raw_parts(b.ptr, b.len)) }
            .into_owned();
        unsafe { release_buf(b) };
        s
    }

    #[test]
    fn sanitize_keys() {
        assert_eq!(sanitize_key("abc-12"), "abc-12");
        assert_eq!(sanitize_key("../x"), "_.._x");
        assert_eq!(sanitize_key(""), "_");
        assert_eq!(sanitize_key("a/b\\c\0"), "a_b_c_");
        assert_eq!(sanitize_key(".hidden"), "_.hidden");
    }

    #[test]
    fn sanitize_long_keys_stay_distinct() {
        let base = "x".repeat(210);
        let a = format!("{base}a-0123abcd");
        let b = format!("{base}b-0123abcd");
        let (sa, sb) = (sanitize_key(&a), sanitize_key(&b));
        assert_ne!(sa, sb);
        assert!(sa.len() <= MAX_KEY_DIR_LEN && sb.len() <= MAX_KEY_DIR_LEN);
        assert_eq!(sanitize_key(&a), sa, "deterministic");
        // Exactly at the limit: unchanged.
        let edge = "y".repeat(MAX_KEY_DIR_LEN);
        assert_eq!(sanitize_key(&edge), edge);
        // Unicode collapses to '_' and is still hashed on the original key.
        let u1 = "\u{e9}".repeat(205);
        let u2 = format!("{}\u{e8}", "\u{e9}".repeat(204));
        assert_ne!(sanitize_key(&u1), sanitize_key(&u2));
    }

    #[test]
    fn get_info_reports_dirs() {
        let root = test_root();
        let inst = new_instance(PluginId(9100), "core-info", 0);
        let vt = vtable().unwrap();
        let mut b = SwimbleBuf::ZERO;
        let st = unsafe { (vt.get_info.unwrap())(inst.as_host_ptr(), &mut b) };
        assert_eq!(st, SWIMBLE_OK);
        let v: serde_json::Value = serde_json::from_str(&buf_string(&mut b)).unwrap();
        assert_eq!(v["plugin_key"], "core-info");
        assert_eq!(v["plugin_id"], 9100);
        assert_eq!(v["abi"], "1.0");
        let dd = PathBuf::from(v["data_dir"].as_str().unwrap());
        assert_eq!(dd, root.join("core-info"));
        assert!(dd.is_dir());
        assert!(v["platform"].is_string());
        // NULL out pointer.
        let st = unsafe { (vt.get_info.unwrap())(inst.as_host_ptr(), std::ptr::null_mut()) };
        assert_eq!(st, SWIMBLE_INVALID_ARG);
        // Unknown host.
        let st = unsafe { (vt.get_info.unwrap())(std::ptr::null(), &mut b) };
        assert_eq!(st, SWIMBLE_INVALID_ARG);
        assert!(b.ptr.is_null());
    }

    #[test]
    fn open_url_rules() {
        let _g = crate::plugin_host::testing::fake_lock();
        let vt = vtable().unwrap();
        let open = vt.open_url.unwrap();
        let denied = new_instance(PluginId(9101), "core-url", 0);
        let ok = new_instance(PluginId(9102), "core-url2", SWIMBLE_CAP_OPEN_URL);
        let s = SwimbleStr::new("https://example.com/");
        assert_eq!(unsafe { open(denied.as_host_ptr(), s) }, SWIMBLE_DENIED);

        let prev = manager().delegate();
        manager().set_delegate(None);
        assert_eq!(unsafe { open(ok.as_host_ptr(), s) }, SWIMBLE_UNSUPPORTED);
        let d = RecordingDelegate::new();
        manager().set_delegate(Some(d.clone()));
        assert_eq!(unsafe { open(ok.as_host_ptr(), s) }, SWIMBLE_OK);
        assert_eq!(
            unsafe { open(ok.as_host_ptr(), SwimbleStr::new("mailto:a@b.c")) },
            SWIMBLE_OK
        );
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "",
            "https://a\nb",
        ] {
            assert_eq!(
                unsafe { open(ok.as_host_ptr(), SwimbleStr::new(bad)) },
                SWIMBLE_INVALID_ARG,
                "{bad}"
            );
        }
        let invalid = SwimbleStr {
            ptr: std::ptr::null(),
            len: 3,
        };
        assert_eq!(
            unsafe { open(ok.as_host_ptr(), invalid) },
            SWIMBLE_INVALID_ARG
        );
        let long = format!("https://{}", "a".repeat(MAX_URL_LEN));
        assert_eq!(
            unsafe { open(ok.as_host_ptr(), SwimbleStr::new(&long)) },
            SWIMBLE_INVALID_ARG
        );
        // A garbage length is rejected before the pointer is read.
        let tiny = b"https://x";
        let huge = SwimbleStr {
            ptr: tiny.as_ptr().cast(),
            len: usize::MAX / 2,
        };
        assert_eq!(unsafe { open(ok.as_host_ptr(), huge) }, SWIMBLE_INVALID_ARG);
        let calls = d.take();
        assert_eq!(
            calls,
            vec![
                "open_url:https://example.com/".to_string(),
                "open_url:mailto:a@b.c".to_string()
            ]
        );
        manager().set_delegate(prev);
    }

    #[test]
    fn write_atomic_replaces() {
        let root = test_root();
        let p = root.join("atomic-test.bin");
        write_atomic(&p, b"one").unwrap();
        write_atomic(&p, b"two").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
    }
}
