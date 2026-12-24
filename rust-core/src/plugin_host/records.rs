//! Persistent plugin records (`plugins.json`).
//!
//! One [`PluginRecord`] per installed or discovered plugin: where its library
//! lives, its hash, whether it is enabled/trusted, per-plugin switches,
//! binding policy and capability grants. The store is a small JSON file:
//!
//! * macOS: `~/Library/Application Support/Swimble/plugins.json`
//! * Linux: `$XDG_DATA_HOME/Swimble/plugins.json` (default `~/.local/share`)
//!
//! Writes are atomic (temp file in the same directory + `rename`). Unknown
//! JSON fields are ignored so older builds can read newer files.

use super::binding::BindingPolicy;
use super::HostError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Current `plugins.json` schema version.
pub const RECORDS_VERSION: u32 = 1;

/// One plugin as persisted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginRecord {
    /// Stable identifier (see [`plugin_key_for_path`]); the uniffi `key`.
    pub key: String,
    /// Absolute path of the plugin library.
    pub path: PathBuf,
    /// sha256 (hex) of the library at install/last load.
    pub lib_sha256: Option<String>,
    /// sha256 the user trusted. Trust is void when it differs from `lib_sha256`.
    pub trusted_sha256: Option<String>,
    /// Load at launch.
    pub enabled: bool,
    /// Positional audio allowed (`deactivateFeatures(POSITIONAL)` otherwise).
    pub positional_enabled: bool,
    /// Keyboard events (`onKeyEvent`) allowed. Opt-in.
    pub keyboard_enabled: bool,
    /// Audio hooks (`onAudio*`) allowed.
    pub audio_hooks_enabled: bool,
    pub binding: BindingPolicy,
    pub follow_focus: bool,
    /// Call `swimble_plugin_attach` when available.
    pub extension_enabled: bool,
    /// Granted capability names (`abi::CAPABILITY_NAMES`).
    pub grants: Vec<String>,
    /// Bundle slug and version when installed from a `.mumble_plugin`.
    pub bundle_slug: Option<String>,
    pub bundle_version: Option<String>,
    /// Discovered read-only in Mumble's own plugin folder.
    pub found_in_mumble: bool,
    /// Display name: from the manifest or file name at install, then cached
    /// from the last load.
    pub name: Option<String>,
    /// Plugin version ("1.2.3"): the manifest's, else cached from the last load.
    pub version: Option<String>,
    /// Author cached from the last load.
    pub author: Option<String>,
    /// Description cached from the last load.
    pub description: Option<String>,
    /// Capability names the plugin requests: the bundle manifest's
    /// `<permission>` entries at install, refreshed from
    /// `SwimblePluginV1.requested_caps` after each attach. Shown in the trust
    /// dialog *before* the first enable.
    pub requested_caps: Vec<String>,
    /// `<service min="N">name</service>` requirements from the manifest.
    pub services: Vec<(String, u32)>,
    /// `<update url>` from the manifest.
    pub update_url: Option<String>,
    /// Root of the installed bundle (`<plugins>/<slug>/<version>/`); this is
    /// what `swimble.core` reports as `bundle_dir`. `None` for libraries that
    /// were not installed from a bundle (then the library's directory is used).
    pub install_dir: Option<PathBuf>,
    /// Mumble feature names ("positional", "audio") seen at the last load,
    /// so the UI can still list an unloaded plugin where it belongs.
    pub features: Vec<String>,
}

impl Default for PluginRecord {
    fn default() -> Self {
        Self {
            key: String::new(),
            path: PathBuf::new(),
            lib_sha256: None,
            trusted_sha256: None,
            enabled: false,
            positional_enabled: true,
            keyboard_enabled: false,
            audio_hooks_enabled: true,
            binding: BindingPolicy::BoundConnection,
            follow_focus: false,
            extension_enabled: true,
            grants: Vec::new(),
            bundle_slug: None,
            bundle_version: None,
            found_in_mumble: false,
            name: None,
            version: None,
            author: None,
            description: None,
            requested_caps: Vec::new(),
            services: Vec::new(),
            update_url: None,
            install_dir: None,
            features: Vec::new(),
        }
    }
}

impl PluginRecord {
    /// A record for `path` with default switches.
    pub fn for_path(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        Self {
            key: plugin_key_for_path(&path),
            path,
            ..Default::default()
        }
    }

    /// Directory reported as `swimble.core` `bundle_dir`.
    pub fn bundle_dir(&self) -> Option<PathBuf> {
        self.install_dir
            .clone()
            .or_else(|| self.path.parent().map(Path::to_path_buf))
    }

    /// Trusted before for another hash: the library changed since.
    pub fn trust_outdated(&self) -> bool {
        self.trusted_sha256.is_some() && !self.is_trusted()
    }

    /// Trusted for its current hash.
    pub fn is_trusted(&self) -> bool {
        matches!((&self.trusted_sha256, &self.lib_sha256), (Some(t), Some(l)) if t.eq_ignore_ascii_case(l))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct RecordsFile {
    version: u32,
    plugins: Vec<PluginRecord>,
    /// Legacy preference paths already migrated (so removals stick).
    migrated_paths: Vec<PathBuf>,
}

/// Stable key for a library path: `<file-stem>-<8 hex of sha256(path)>`,
/// lower-case, `[a-z0-9-]` only.
pub fn plugin_key_for_path(path: &Path) -> String {
    let stem: String = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let stem = stem.trim_matches('-');
    let digest = Sha256::digest(path.to_string_lossy().as_bytes());
    let short: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
    if stem.is_empty() {
        format!("plugin-{short}")
    } else {
        format!("{stem}-{short}")
    }
}

/// sha256 of a file as lower-case hex.
pub fn sha256_file(path: &Path) -> Result<String, HostError> {
    let bytes =
        std::fs::read(path).map_err(|e| HostError::Io(format!("{}: {e}", path.display())))?;
    Ok(Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Swimble's per-user data directory (parent of `plugins.json` and `Plugins/`).
pub fn default_data_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Application Support/Swimble"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .map(|d| d.join("Swimble"))
    }
}

/// Default `plugins.json` location.
pub fn default_records_path() -> Option<PathBuf> {
    default_data_dir().map(|d| d.join("plugins.json"))
}

/// In-memory copy of `plugins.json` plus its path.
#[derive(Debug)]
pub struct RecordStore {
    path: PathBuf,
    file: RecordsFile,
}

impl RecordStore {
    /// Load from `path`; a missing file yields an empty store. A corrupt file
    /// is moved aside to `plugins.json.corrupt` and an empty store returned.
    pub fn load(path: impl Into<PathBuf>) -> Result<Self, HostError> {
        let path = path.into();
        let file = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<RecordsFile>(&bytes) {
                Ok(f) => f,
                Err(e) => {
                    crate::log!(
                        "[plugins] {} is corrupt ({e}); starting fresh",
                        path.display()
                    );
                    let _ = std::fs::rename(&path, path.with_extension("json.corrupt"));
                    RecordsFile::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => RecordsFile::default(),
            Err(e) => return Err(HostError::Io(format!("{}: {e}", path.display()))),
        };
        Ok(Self { path, file })
    }

    /// Path this store persists to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn records(&self) -> &[PluginRecord] {
        &self.file.plugins
    }

    pub fn get(&self, key: &str) -> Option<&PluginRecord> {
        self.file.plugins.iter().find(|r| r.key == key)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut PluginRecord> {
        self.file.plugins.iter_mut().find(|r| r.key == key)
    }

    pub fn find_by_path(&self, path: &Path) -> Option<&PluginRecord> {
        self.file.plugins.iter().find(|r| r.path == path)
    }

    /// Insert or replace (by key). Does not save.
    pub fn upsert(&mut self, record: PluginRecord) {
        match self.get_mut(&record.key) {
            Some(r) => *r = record,
            None => self.file.plugins.push(record),
        }
    }

    /// Remove by key. Does not save. Returns the removed record.
    pub fn remove(&mut self, key: &str) -> Option<PluginRecord> {
        let i = self.file.plugins.iter().position(|r| r.key == key)?;
        Some(self.file.plugins.remove(i))
    }

    /// Persist atomically (temp file + fsync + rename), creating the directory.
    pub fn save(&mut self) -> Result<(), HostError> {
        self.file.version = RECORDS_VERSION;
        let dir = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)
            .map_err(|e| HostError::Io(format!("{}: {e}", dir.display())))?;
        let json = serde_json::to_vec_pretty(&self.file)
            .map_err(|e| HostError::Internal(e.to_string()))?;
        let mut tmp =
            tempfile::NamedTempFile::new_in(dir).map_err(|e| HostError::Io(e.to_string()))?;
        tmp.write_all(&json)
            .map_err(|e| HostError::Io(e.to_string()))?;
        tmp.as_file()
            .sync_all()
            .map_err(|e| HostError::Io(e.to_string()))?;
        tmp.persist(&self.path)
            .map_err(|e| HostError::Io(format!("{}: {}", self.path.display(), e.error)))?;
        Ok(())
    }

    /// Import legacy `ClientPreferences.pluginPaths` entries: every path not
    /// already known and not migrated before becomes a disabled record
    /// (positional plugins historically were enabled by being listed, so they
    /// are imported enabled). Returns the keys of new records. Does not save.
    pub fn migrate_legacy_paths(&mut self, paths: &[PathBuf], enabled: bool) -> Vec<String> {
        let mut added = Vec::new();
        for p in paths {
            if self.file.migrated_paths.contains(p) {
                continue;
            }
            self.file.migrated_paths.push(p.clone());
            if self.find_by_path(p).is_some() {
                continue;
            }
            let record = PluginRecord {
                enabled,
                ..PluginRecord::for_path(p)
            };
            added.push(record.key.clone());
            self.file.plugins.push(record);
        }
        added
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_empty_and_save_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/plugins.json");
        let mut store = RecordStore::load(&path).unwrap();
        assert!(store.records().is_empty());
        let mut rec = PluginRecord::for_path("/x/libprobe.so");
        rec.enabled = true;
        rec.grants = vec!["ui".into()];
        rec.binding = BindingPolicy::AllConnections;
        store.upsert(rec.clone());
        store.save().unwrap();
        let again = RecordStore::load(&path).unwrap();
        assert_eq!(again.records(), &[rec]);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"all_connections\""));
        assert!(text.contains("\"version\": 1"));
    }

    #[test]
    fn upsert_replaces_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = RecordStore::load(dir.path().join("p.json")).unwrap();
        let mut r = PluginRecord::for_path("/a/b.dylib");
        store.upsert(r.clone());
        r.enabled = true;
        store.upsert(r.clone());
        assert_eq!(store.records().len(), 1);
        assert!(store.get(&r.key).unwrap().enabled);
        assert_eq!(store.remove(&r.key), Some(r));
        assert!(store.records().is_empty());
    }

    #[test]
    fn unknown_fields_and_missing_fields_tolerated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins.json");
        std::fs::write(
            &path,
            r#"{"version":7,"future":1,"plugins":[{"key":"k","path":"/p.so","shiny":true}]}"#,
        )
        .unwrap();
        let store = RecordStore::load(&path).unwrap();
        let r = store.get("k").unwrap();
        assert!(r.positional_enabled && r.extension_enabled && !r.enabled);
    }

    #[test]
    fn corrupt_file_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins.json");
        std::fs::write(&path, b"{not json").unwrap();
        let store = RecordStore::load(&path).unwrap();
        assert!(store.records().is_empty());
        assert!(dir.path().join("plugins.json.corrupt").exists());
    }

    #[test]
    fn migration_is_idempotent_and_respects_removal() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = RecordStore::load(dir.path().join("p.json")).unwrap();
        let paths = vec![PathBuf::from("/m/a.dylib"), PathBuf::from("/m/b.dylib")];
        let added = store.migrate_legacy_paths(&paths, true);
        assert_eq!(added.len(), 2);
        assert!(store.records().iter().all(|r| r.enabled));
        assert!(store.migrate_legacy_paths(&paths, true).is_empty());
        let k = added[0].clone();
        store.remove(&k);
        store.save().unwrap();
        let mut again = RecordStore::load(store.path()).unwrap();
        assert!(again.migrate_legacy_paths(&paths, true).is_empty());
        assert!(again.get(&k).is_none());
    }

    #[test]
    fn keys_are_stable_and_sanitized() {
        let k1 = plugin_key_for_path(Path::new("/A/My Plugin.dylib"));
        let k2 = plugin_key_for_path(Path::new("/A/My Plugin.dylib"));
        let k3 = plugin_key_for_path(Path::new("/B/My Plugin.dylib"));
        assert_eq!(k1, k2);
        assert_ne!(k1, k3);
        assert!(k1.starts_with("my-plugin-"));
        assert!(k1
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
    }

    #[test]
    fn trust_requires_matching_hash() {
        let mut r = PluginRecord::for_path("/p.so");
        assert!(!r.is_trusted());
        r.lib_sha256 = Some("AB".into());
        r.trusted_sha256 = Some("ab".into());
        assert!(r.is_trusted());
        r.lib_sha256 = Some("cd".into());
        assert!(!r.is_trusted());
    }

    #[test]
    fn sha256_of_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(
            sha256_file(&p).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
