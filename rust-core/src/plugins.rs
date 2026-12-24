//! Path-loaded positional plugins ("Advanced audio → positional plugin").
//!
//! The old per-window host (`native/plugin_host.cpp`, polled under each
//! mixer's mutex) is gone: a plugin is now opened once per realpath+inode by
//! `plugin_host::loader`, polled on plugin-main by
//! `plugin_host::positional`, and every window's mixer reads the published
//! frame lock-free.
//!
//! * Modern (API 1.0/1.2) plugins run the full Mumble enable sequence through
//!   the global `PluginManager` (they get the real Mumble API and callbacks;
//!   no Swimble extension, no audio hooks, no keyboard) under the key
//!   `positional:<realpath>`.
//! * Legacy `getMumblePlugin` plugins are driven through the libc++ shim.
//! * One plugin is path-loaded at a time (process-wide, not per window);
//!   loading another one unloads the previous one, and loading the same file
//!   again from another window reuses it.
//! * A library image is never activated twice (Mumble plugins keep global
//!   state such as their plugin id): if the same image is already active —
//!   e.g. enabled from the plugin list under its record key — it is reused
//!   (polled if it was not), and unloading only undoes what loading did.

use crate::plugin_host::binding::BindingPolicy;
use crate::plugin_host::ids::PluginId;
use crate::plugin_host::loader::{self, PluginKind};
use crate::plugin_host::mumble_ffi::Feature;
use crate::plugin_host::{legacy, manager, positional, Activation, HostError, PluginState};
use parking_lot::Mutex;
use std::path::Path;
use std::sync::Arc;

/// The currently path-loaded plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Loaded {
    /// `owned`: activated by [`load`] (unload deactivates it). Otherwise an
    /// already-active plugin was reused; `started_polling` says whether
    /// [`load`] registered it with the poller (unload then unregisters it).
    Modern {
        key: String,
        id: PluginId,
        owned: bool,
        started_polling: bool,
    },
    /// `handle` is `None` when the image was already enabled from the plugin
    /// list (the manager polls it; unloading here leaves it running).
    Legacy {
        handle: Option<u64>,
        realpath: String,
    },
}

static LOADED: Mutex<Option<Loaded>> = Mutex::new(None);

/// Key under which a path-loaded modern plugin is registered.
pub fn plugin_key(realpath: &Path) -> String {
    format!("positional:{}", realpath.display())
}

const UNSUPPORTED: &str = "Could not load plugin. Use a native macOS legacy positional plugin or a Mumble API 1.0/1.2 plugin with positional audio support.";

/// Load `path` as the positional plugin. Returns a status line for the UI.
pub fn load(path: &str) -> Result<String, String> {
    let lib = loader::open(Path::new(path)).map_err(|e| format!("{UNSUPPORTED}\n{e}"))?;
    let realpath = lib.realpath.display().to_string();
    let (kind, symbols) = loader::classify(&lib).map_err(|e| format!("{UNSUPPORTED}\n{e}"))?;
    match kind {
        PluginKind::Legacy => {
            if matches!(&*LOADED.lock(), Some(Loaded::Legacy { realpath: r, .. }) if *r == realpath)
            {
                return Ok(format!("Loaded {path}"));
            }
            if manager().legacy_active_for(&lib.realpath) {
                // Enabled from the plugin list: already polled, reuse it.
                unload();
                *LOADED.lock() = Some(Loaded::Legacy {
                    handle: None,
                    realpath,
                });
                return Ok(format!("Loaded {path}"));
            }
            let plugin = legacy::load(&lib).map_err(|e| format!("{UNSUPPORTED}\n{e}"))?;
            unload();
            let handle = Some(positional::start_legacy(plugin));
            *LOADED.lock() = Some(Loaded::Legacy { handle, realpath });
            Ok(format!("Loaded {path}"))
        }
        PluginKind::Modern | PluginKind::Extension => {
            if symbols.init_positional_data.is_none() {
                return Err(format!(
                    "{UNSUPPORTED}\n{path} does not provide positional data"
                ));
            }
            let key = plugin_key(&lib.realpath);
            // Same image already active (path-loaded before, or enabled from
            // the plugin list under its record key)? Never activate it twice.
            let active = manager().plugins().into_iter().find(|p| {
                p.state() == PluginState::Active
                    && (p.library.as_ref().is_some_and(|l| Arc::ptr_eq(l, &lib))
                        || p.path == lib.realpath)
            });
            if let Some(p) = active {
                let current =
                    matches!(&*LOADED.lock(), Some(Loaded::Modern { id, .. }) if *id == p.id);
                if current {
                    return Ok(format!("Loaded {path}"));
                }
                unload();
                let started_polling = !positional::is_polled(p.id);
                if started_polling {
                    positional::start(&p);
                }
                *LOADED.lock() = Some(Loaded::Modern {
                    key: p.key.clone(),
                    id: p.id,
                    owned: p.key == key,
                    started_polling,
                });
                return Ok(format!("Loaded {path}"));
            }
            unload();
            let activation = Activation {
                key: key.clone(),
                path: lib.realpath.clone(),
                symbols,
                library: Some(lib),
                granted_caps: 0,
                extension_allowed: false,
                positional_enabled: true,
                keyboard_enabled: false,
                audio_hooks_enabled: false,
                binding: BindingPolicy::BoundConnection,
                follow_focus: true,
            };
            let plugin = manager()
                .activate(activation)
                .map_err(|e| format!("{UNSUPPORTED}\n{e}"))?;
            if plugin.symbols.features() & Feature::POSITIONAL == 0 {
                // Mumble only polls plugins that declare the feature, but the
                // old host polled any plugin with the exports; keep that.
                positional::start(&plugin);
            }
            *LOADED.lock() = Some(Loaded::Modern {
                key,
                id: plugin.id,
                owned: true,
                started_polling: false,
            });
            Ok(format!("Loaded {path}"))
        }
    }
}

/// Unload the path-loaded plugin (unlinks it; a modern plugin runs its
/// disable sequence).
pub fn unload() {
    let Some(loaded) = LOADED.lock().take() else {
        return;
    };
    match loaded {
        Loaded::Legacy { handle, .. } => {
            if let Some(handle) = handle {
                positional::stop_legacy(handle)
            }
        }
        Loaded::Modern {
            id,
            owned: false,
            started_polling,
            ..
        } => {
            // Reused a plugin enabled elsewhere: leave it running.
            if started_polling {
                if let Some(p) = manager().plugin(id) {
                    positional::stop(&p);
                }
            }
        }
        Loaded::Modern { key, id, .. } => {
            if let Some(p) = manager().plugin(id) {
                match manager().deactivate(p.id) {
                    Ok(report) if !report.is_empty() => {
                        crate::log!("[plugins] {key} leaked memory: {report:?}")
                    }
                    Ok(_) => {}
                    Err(HostError::InvalidPluginId) => {}
                    Err(e) => crate::log!("[plugins] unloading {key} failed: {e}"),
                }
            }
        }
    }
}

/// Whether the legacy library at `realpath` is the path-loaded positional
/// plugin (and polled by it).
pub fn legacy_path_loaded(realpath: &Path) -> bool {
    let realpath = realpath.display().to_string();
    matches!(&*LOADED.lock(), Some(Loaded::Legacy { handle: Some(_), realpath: r }) if *r == realpath)
}

/// Whether a plugin is path-loaded.
pub fn is_loaded() -> bool {
    LOADED.lock().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::loader::fixtures::build;
    use crate::plugin_host::testing::fake_lock;
    use std::time::{Duration, Instant};

    fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    /// Ported from the old `native_plugin_abi_and_context_are_compatible`:
    /// the same fixture, now loaded through plugin_host and polled on
    /// plugin-main, and read lock-free like the mixers do.
    #[test]
    fn native_plugin_abi_and_context_are_compatible() {
        let _g = fake_lock();
        let lib = build("positional_plugin.cpp", "positional_fixture", &[]);
        let status = load(lib.to_str().unwrap()).unwrap();
        assert!(status.starts_with("Loaded"), "{status}");
        assert!(is_loaded());
        // Loading again (another window) reuses the same plugin.
        assert!(load(lib.to_str().unwrap()).is_ok());
        let key = plugin_key(&std::fs::canonicalize(&lib).unwrap());
        let id = manager().plugin_by_key(&key).unwrap().id;
        wait_for("positional frame", || {
            positional::current().is_some_and(|f| f.plugin == Some(id))
        });
        let data = positional::current().unwrap();
        assert_eq!(data.avatar_pos, [1.0, 2.0, 3.0]);
        assert_eq!(data.camera_pos, [4.0, 5.0, 6.0]);
        assert_eq!(data.camera_dir, [0.0, 0.0, 1.0]);
        assert_eq!(data.camera_axis, [0.0, 1.0, 0.0]);
        assert_eq!(data.context, b"SharedGame\0world");
        assert_eq!(data.identity, "player");
        unload();
        assert!(!is_loaded());
        assert!(manager().plugin_by_key(&key).is_none());
        wait_for("frame cleared", || {
            positional::current().is_none_or(|f| f.plugin != Some(id))
        });
        unload(); // idempotent
    }

    fn list_activation(lib: Arc<loader::Library>, key: &str) -> Activation {
        Activation {
            key: key.into(),
            path: lib.realpath.clone(),
            symbols: loader::resolve(&lib).unwrap(),
            library: Some(lib),
            granted_caps: 0,
            extension_allowed: false,
            positional_enabled: false,
            keyboard_enabled: false,
            audio_hooks_enabled: false,
            binding: BindingPolicy::BoundConnection,
            follow_focus: true,
        }
    }

    fn instances_of(lib: &Arc<loader::Library>) -> usize {
        manager()
            .plugins()
            .iter()
            .filter(|p| p.library.as_ref().is_some_and(|l| Arc::ptr_eq(l, lib)))
            .count()
    }

    #[test]
    fn image_enabled_from_the_list_is_reused_not_activated_twice() {
        let _g = fake_lock();
        let path = build("positional_plugin.cpp", "positional_fixture_listed", &[]);
        let lib = loader::open(&path).unwrap();
        let listed = manager()
            .activate(list_activation(Arc::clone(&lib), "list:positional_fixture"))
            .unwrap();
        assert!(!positional::is_polled(listed.id));
        load(path.to_str().unwrap()).unwrap();
        assert_eq!(instances_of(&lib), 1);
        assert!(manager()
            .plugin_by_key(&plugin_key(&lib.realpath))
            .is_none());
        // Path-loading polls it, like the old host.
        assert!(positional::is_polled(listed.id));
        // Loading again is a no-op.
        load(path.to_str().unwrap()).unwrap();
        assert_eq!(instances_of(&lib), 1);
        // Unloading undoes only the polling; the list's plugin stays active.
        unload();
        assert!(!is_loaded());
        assert!(!positional::is_polled(listed.id));
        assert_eq!(listed.state(), PluginState::Active);
        manager().deactivate(listed.id).unwrap();
        assert_eq!(instances_of(&lib), 0);
    }

    #[test]
    fn path_loaded_image_cannot_be_enabled_again_from_the_list() {
        let _g = fake_lock();
        let path = build("positional_plugin.cpp", "positional_fixture_pathfirst", &[]);
        load(path.to_str().unwrap()).unwrap();
        let lib = loader::open(&path).unwrap();
        assert_eq!(instances_of(&lib), 1);
        let err = manager()
            .activate(list_activation(Arc::clone(&lib), "list:pathfirst"))
            .unwrap_err();
        assert!(
            matches!(err, HostError::Denied(ref m) if m.contains("already active")),
            "{err:?}"
        );
        assert_eq!(instances_of(&lib), 1);
        unload();
        assert_eq!(instances_of(&lib), 0);
        // Once unloaded the list may enable it.
        let p = manager()
            .activate(list_activation(Arc::clone(&lib), "list:pathfirst"))
            .unwrap();
        manager().deactivate(p.id).unwrap();
    }

    #[test]
    fn rejects_non_plugins_and_plugins_without_positional_data() {
        let _g = fake_lock();
        let err = load("/nonexistent/plugin.dylib").unwrap_err();
        assert!(err.starts_with("Could not load plugin"), "{err}");
        let lib = build(
            "probe_plugin.c",
            "positional_probe_nopos",
            &["PARTIAL_POSITIONAL"],
        );
        let err = load(lib.to_str().unwrap()).unwrap_err();
        assert!(err.contains("does not provide positional data"), "{err}");
        assert!(!is_loaded());
    }

    #[test]
    fn legacy_plugins_are_polled_too() {
        let _g = fake_lock();
        let lib = build("legacy_plugin.cpp", "positional_legacy", &[]);
        load(lib.to_str().unwrap()).unwrap();
        wait_for("legacy frame", || {
            positional::current().is_some_and(|f| f.identity.starts_with("player-"))
        });
        let f = positional::current().unwrap();
        assert_eq!(f.avatar_pos, [1.0, 2.0, 3.0]);
        assert!(f.context.starts_with(b"Legacy Fixture"));
        unload();
        assert!(!is_loaded());
    }
}
