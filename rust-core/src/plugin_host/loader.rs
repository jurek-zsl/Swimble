//! Library loading and symbol resolution.
//!
//! # Contract
//!
//! * [`open`] — `dlopen(path, RTLD_NOW | RTLD_LOCAL | RTLD_NODELETE)` **once per
//!   (realpath, inode)**; a second call for the same file returns the same
//!   [`Arc<Library>`]. Libraries are never `dlclose`d (ObjC/libwebrtc images
//!   cannot be unloaded safely). Before opening on macOS, [`check_architecture`]
//!   inspects the Mach-O header/fat slices and fails with
//!   [`HostError::Load`] "Intel-only plugin cannot load in native arm64
//!   Swimble" (or the reverse) instead of an opaque `dlopen` error.
//! * [`resolve`] — applies Mumble's symbol rules: all six
//!   [`MANDATORY_EXPORTS`] present →
//!   [`PluginKind::Modern`] (or [`PluginKind::Extension`] when both
//!   `swimble_plugin_abi_version` and `swimble_plugin_attach` are present too);
//!   otherwise `getMumblePlugin` present → [`PluginKind::Legacy`]; otherwise
//!   [`HostError::Load`]. Every optional `mumble_*` export is resolved into
//!   [`PluginSymbols`]. Resolution must not call any plugin function.
//! * [`probe`] — open + resolve + read name/version/author/description/API
//!   version/features *without* calling `mumble_init` (validation load used by
//!   the installer and the Plugins tab). The metadata getters (and the
//!   legacy `getMumblePlugin` validation) run on plugin-main like every other
//!   call into a plugin; `dlopen` itself (and so the library's static
//!   constructors) runs on the caller's thread.
//!
//! Positional functions follow Mumble's all-or-nothing rule: unless
//! `initPositionalData`, `fetchPositionalData` and `shutdownPositionalData`
//! are all exported, none of them is used.
//!
//! A library file replaced on disk at a path that is already loaded cannot be
//! loaded again (the dynamic linker hands back the old image); [`open`]
//! reports that as "restart Swimble" instead of silently using old code.
//!
//! Tests build [`PluginSymbols`] directly from Rust `extern "C"` functions
//! (see `plugin_host::testing`), so nothing outside this file depends on
//! `dlopen` details.

use super::ext::abi::{SwimblePluginAbiVersionFn, SwimblePluginAttachFn};
use super::mumble_ffi::*;
use super::HostError;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::ffi::{c_void, CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// How a library talks to the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    /// `getMumblePlugin`/`getMumblePlugin2` positional plugin (see `legacy.rs`).
    Legacy,
    /// Mumble plugin API 1.x.
    Modern,
    /// Modern plugin that also exports the Swimble extension symbols.
    Extension,
}

/// An opened library. Never closed; dropping it only drops the bookkeeping.
#[derive(Debug)]
pub struct Library {
    /// `dlopen` handle as an integer (never dereferenced in Rust).
    pub handle: usize,
    /// Canonical path the library was opened from.
    pub realpath: PathBuf,
    /// Inode of the file at open time (0 where unavailable).
    pub inode: u64,
}

/// Every export a plugin may provide. `None` = not exported.
#[derive(Clone, Copy, Default)]
pub struct PluginSymbols {
    // Mandatory for modern plugins.
    pub init: Option<MumbleInitFn>,
    pub shutdown: Option<MumbleShutdownFn>,
    pub get_name: Option<MumbleGetNameFn>,
    pub get_api_version: Option<MumbleGetApiVersionFn>,
    pub register_api_functions: Option<MumbleRegisterApiFunctionsFn>,
    pub release_resource: Option<MumbleReleaseResourceFn>,
    // Optional.
    pub set_mumble_info: Option<MumbleSetMumbleInfoFn>,
    pub get_version: Option<MumbleGetVersionFn>,
    pub get_author: Option<MumbleGetAuthorFn>,
    pub get_description: Option<MumbleGetDescriptionFn>,
    pub get_features: Option<MumbleGetFeaturesFn>,
    pub deactivate_features: Option<MumbleDeactivateFeaturesFn>,
    pub init_positional_data: Option<MumbleInitPositionalDataFn>,
    pub fetch_positional_data: Option<MumbleFetchPositionalDataFn>,
    pub shutdown_positional_data: Option<MumbleShutdownPositionalDataFn>,
    pub get_positional_data_context_prefix: Option<MumbleGetPositionalDataContextPrefixFn>,
    pub on_server_connected: Option<MumbleOnServerConnectedFn>,
    pub on_server_disconnected: Option<MumbleOnServerDisconnectedFn>,
    pub on_channel_entered: Option<MumbleOnChannelEnteredFn>,
    pub on_channel_exited: Option<MumbleOnChannelExitedFn>,
    pub on_user_talking_state_changed: Option<MumbleOnUserTalkingStateChangedFn>,
    pub on_audio_input: Option<MumbleOnAudioInputFn>,
    pub on_audio_source_fetched: Option<MumbleOnAudioSourceFetchedFn>,
    pub on_audio_output_about_to_play: Option<MumbleOnAudioOutputAboutToPlayFn>,
    pub on_receive_data: Option<MumbleOnReceiveDataFn>,
    pub on_user_added: Option<MumbleOnUserAddedFn>,
    pub on_user_removed: Option<MumbleOnUserRemovedFn>,
    pub on_channel_added: Option<MumbleOnChannelAddedFn>,
    pub on_channel_removed: Option<MumbleOnChannelRemovedFn>,
    pub on_channel_renamed: Option<MumbleOnChannelRenamedFn>,
    pub on_key_event: Option<MumbleOnKeyEventFn>,
    pub on_server_synchronized: Option<MumbleOnServerSynchronizedFn>,
    pub has_update: Option<MumbleHasUpdateFn>,
    pub get_update_download_url: Option<MumbleGetUpdateDownloadUrlFn>,
    // Swimble extension.
    pub swimble_abi_version: Option<SwimblePluginAbiVersionFn>,
    pub swimble_attach: Option<SwimblePluginAttachFn>,
}

impl PluginSymbols {
    /// Kind implied by the resolved symbols (`None` = not a modern plugin).
    pub fn kind(&self) -> Option<PluginKind> {
        let modern = self.init.is_some()
            && self.shutdown.is_some()
            && self.get_name.is_some()
            && self.get_api_version.is_some()
            && self.register_api_functions.is_some()
            && self.release_resource.is_some();
        if !modern {
            None
        } else if self.swimble_abi_version.is_some() && self.swimble_attach.is_some() {
            Some(PluginKind::Extension)
        } else {
            Some(PluginKind::Modern)
        }
    }

    /// Features the plugin declares (`getFeatures`, default NONE).
    pub fn features(&self) -> u32 {
        // SAFETY: plugin export with the documented signature.
        self.get_features.map_or(Feature::NONE, |f| unsafe { f() })
    }
}

impl std::fmt::Debug for PluginSymbols {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginSymbols")
            .field("kind", &self.kind())
            .finish_non_exhaustive()
    }
}

/// Metadata read by a validation load (no `mumble_init`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProbeInfo {
    pub kind: Option<PluginKind>,
    pub name: String,
    pub version: Option<MumbleVersion>,
    pub author: Option<String>,
    pub description: Option<String>,
    pub api_version: Option<MumbleVersion>,
    pub features: u32,
    pub has_update_check: bool,
}

/// Symbol of the legacy positional entry point.
pub const LEGACY_ENTRY: &str = "getMumblePlugin";

/// Opened libraries keyed by (realpath, inode).
type LibraryCache = Mutex<HashMap<(PathBuf, u64), Arc<Library>>>;

fn cache() -> &'static LibraryCache {
    static CACHE: OnceLock<LibraryCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn load_err(path: &Path, msg: impl std::fmt::Display) -> HostError {
    HostError::Load(format!("{}: {msg}", path.display()))
}

#[cfg(unix)]
fn inode_of(meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.ino()
}

#[cfg(not(unix))]
fn inode_of(_meta: &std::fs::Metadata) -> u64 {
    0
}

/// Last `dlerror()` message (thread-local in libc), or a fallback.
fn dl_error() -> String {
    // SAFETY: dlerror returns NULL or a NUL-terminated thread-local string.
    let p = unsafe { libc::dlerror() };
    if p.is_null() {
        "unknown dynamic linker error".into()
    } else {
        // SAFETY: non-null, NUL-terminated (see above).
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// Open a library (see module docs): `dlopen(RTLD_NOW | RTLD_LOCAL |
/// RTLD_NODELETE)` once per (realpath, inode), never closed.
pub fn open(path: &Path) -> Result<Arc<Library>, HostError> {
    let realpath = std::fs::canonicalize(path).map_err(|e| load_err(path, e))?;
    let meta = std::fs::metadata(&realpath).map_err(|e| load_err(path, e))?;
    if !meta.is_file() {
        return Err(load_err(path, "not a regular file"));
    }
    let inode = inode_of(&meta);
    let key = (realpath.clone(), inode);
    if let Some(lib) = cache().lock().get(&key) {
        return Ok(Arc::clone(lib));
    }
    check_architecture(&realpath)?;
    let c_path = CString::new(realpath.as_os_str().as_bytes())
        .map_err(|_| load_err(path, "path contains a NUL byte"))?;
    // No host lock is held here: dlopen runs the library's constructors.
    // SAFETY: valid C string; flags are plain integers.
    let handle = unsafe {
        libc::dlerror();
        libc::dlopen(
            c_path.as_ptr(),
            libc::RTLD_NOW | libc::RTLD_LOCAL | libc::RTLD_NODELETE,
        )
    };
    if handle.is_null() {
        return Err(load_err(path, dl_error()));
    }
    let handle = handle as usize;
    let mut cache = cache().lock();
    if let Some(lib) = cache.get(&key) {
        // Lost a race with another opener; the extra dlopen reference is
        // harmless (libraries are never closed).
        return Ok(Arc::clone(lib));
    }
    if cache
        .values()
        .any(|l| l.handle == handle && l.inode != inode && l.realpath == realpath)
    {
        return Err(load_err(
            path,
            "the library changed on disk since it was loaded; restart Swimble to load the new version",
        ));
    }
    let lib = Arc::new(Library {
        handle,
        realpath,
        inode,
    });
    cache.insert(key, Arc::clone(&lib));
    Ok(lib)
}

/// `dlsym` into a function pointer type.
///
/// # Safety
/// `T` must be the `extern "C"` function pointer type of the export `name`.
unsafe fn sym<T: Copy>(handle: usize, name: &str) -> Option<T> {
    debug_assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*mut c_void>());
    let c_name = CString::new(name).ok()?;
    let p = libc::dlsym(handle as *mut c_void, c_name.as_ptr());
    if p.is_null() {
        None
    } else {
        Some(std::mem::transmute_copy::<*mut c_void, T>(&p))
    }
}

/// Whether `lib` exports `name` (no plugin code runs).
pub fn has_symbol(lib: &Library, name: &str) -> bool {
    // SAFETY: only compared against NULL, never called.
    unsafe { sym::<*mut c_void>(lib.handle, name).is_some() }
}

/// Resolve every export of `lib` and classify it (Mumble's rules, see the
/// module docs). No plugin function is called. For [`PluginKind::Legacy`]
/// the returned symbols are empty (legacy plugins are driven through
/// `legacy.rs`).
pub fn classify(lib: &Library) -> Result<(PluginKind, PluginSymbols), HostError> {
    let h = lib.handle;
    // SAFETY (whole block): each export is resolved into the type documented
    // for it in MumblePlugin.h / swimble_plugin.h (layout-tested mirrors).
    let mut s = unsafe {
        PluginSymbols {
            init: sym(h, "mumble_init"),
            shutdown: sym(h, "mumble_shutdown"),
            get_name: sym(h, "mumble_getName"),
            get_api_version: sym(h, "mumble_getAPIVersion"),
            register_api_functions: sym(h, "mumble_registerAPIFunctions"),
            release_resource: sym(h, "mumble_releaseResource"),
            set_mumble_info: sym(h, "mumble_setMumbleInfo"),
            get_version: sym(h, "mumble_getVersion"),
            get_author: sym(h, "mumble_getAuthor"),
            get_description: sym(h, "mumble_getDescription"),
            get_features: sym(h, "mumble_getFeatures"),
            deactivate_features: sym(h, "mumble_deactivateFeatures"),
            init_positional_data: sym(h, "mumble_initPositionalData"),
            fetch_positional_data: sym(h, "mumble_fetchPositionalData"),
            shutdown_positional_data: sym(h, "mumble_shutdownPositionalData"),
            get_positional_data_context_prefix: sym(h, "mumble_getPositionalDataContextPrefix"),
            on_server_connected: sym(h, "mumble_onServerConnected"),
            on_server_disconnected: sym(h, "mumble_onServerDisconnected"),
            on_channel_entered: sym(h, "mumble_onChannelEntered"),
            on_channel_exited: sym(h, "mumble_onChannelExited"),
            on_user_talking_state_changed: sym(h, "mumble_onUserTalkingStateChanged"),
            on_audio_input: sym(h, "mumble_onAudioInput"),
            on_audio_source_fetched: sym(h, "mumble_onAudioSourceFetched"),
            on_audio_output_about_to_play: sym(h, "mumble_onAudioOutputAboutToPlay"),
            on_receive_data: sym(h, "mumble_onReceiveData"),
            on_user_added: sym(h, "mumble_onUserAdded"),
            on_user_removed: sym(h, "mumble_onUserRemoved"),
            on_channel_added: sym(h, "mumble_onChannelAdded"),
            on_channel_removed: sym(h, "mumble_onChannelRemoved"),
            on_channel_renamed: sym(h, "mumble_onChannelRenamed"),
            on_key_event: sym(h, "mumble_onKeyEvent"),
            on_server_synchronized: sym(h, "mumble_onServerSynchronized"),
            has_update: sym(h, "mumble_hasUpdate"),
            get_update_download_url: sym(h, "mumble_getUpdateDownloadURL"),
            swimble_abi_version: sym(h, "swimble_plugin_abi_version"),
            swimble_attach: sym(h, "swimble_plugin_attach"),
        }
    };
    apply_positional_rule(&mut s);
    if let Some(kind) = s.kind() {
        return Ok((kind, s));
    }
    if has_symbol(lib, LEGACY_ENTRY) {
        return Ok((PluginKind::Legacy, PluginSymbols::default()));
    }
    let missing: Vec<&str> = MANDATORY_EXPORTS
        .iter()
        .copied()
        .filter(|name| !has_symbol(lib, name))
        .collect();
    Err(load_err(
        &lib.realpath,
        format!(
            "not a Mumble plugin (missing {} and no {LEGACY_ENTRY})",
            missing.join(", ")
        ),
    ))
}

/// Mumble: positional audio is all-or-nothing.
fn apply_positional_rule(s: &mut PluginSymbols) {
    let all = s.init_positional_data.is_some()
        && s.fetch_positional_data.is_some()
        && s.shutdown_positional_data.is_some();
    if !all {
        s.init_positional_data = None;
        s.fetch_positional_data = None;
        s.shutdown_positional_data = None;
    }
}

/// Resolve every export of `lib` (see module docs). A legacy plugin resolves
/// to empty symbols (`kind() == None`); use [`classify`] to tell it apart.
pub fn resolve(lib: &Library) -> Result<PluginSymbols, HostError> {
    classify(lib).map(|(_, s)| s)
}

/// CPU architecture of an image slice or of the running process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Arm64,
    X86,
    Arm,
    PowerPc,
    Other(u32),
}

impl Arch {
    /// Architecture of the running process.
    pub const fn native() -> Arch {
        if cfg!(target_arch = "x86_64") {
            Arch::X86_64
        } else if cfg!(target_arch = "aarch64") {
            Arch::Arm64
        } else if cfg!(target_arch = "x86") {
            Arch::X86
        } else if cfg!(target_arch = "arm") {
            Arch::Arm
        } else {
            Arch::Other(0)
        }
    }

    fn from_macho_cpu(cpu: u32) -> Arch {
        const ABI64: u32 = 0x0100_0000;
        match cpu {
            c if c == 7 | ABI64 => Arch::X86_64,
            c if c == 12 | ABI64 => Arch::Arm64,
            7 => Arch::X86,
            12 => Arch::Arm,
            18 => Arch::PowerPc,
            c if c == 18 | ABI64 => Arch::PowerPc,
            other => Arch::Other(other),
        }
    }

    fn from_elf_machine(m: u16) -> Arch {
        match m {
            62 => Arch::X86_64,
            183 => Arch::Arm64,
            3 => Arch::X86,
            40 => Arch::Arm,
            20 | 21 => Arch::PowerPc,
            other => Arch::Other(u32::from(other)),
        }
    }

    fn label(self) -> String {
        match self {
            Arch::X86_64 => "Intel (x86_64)".into(),
            Arch::Arm64 => "Apple silicon / arm64".into(),
            Arch::X86 => "32-bit Intel (i386)".into(),
            Arch::Arm => "32-bit ARM".into(),
            Arch::PowerPc => "PowerPC".into(),
            Arch::Other(c) => format!("CPU type {c:#x}"),
        }
    }

    /// Short name ("x86_64", "arm64", ...) as used in bundle manifests.
    pub fn short_name(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64",
            Arch::Arm64 => "arm64",
            Arch::X86 => "x86",
            Arch::Arm => "arm",
            Arch::PowerPc => "ppc",
            Arch::Other(_) => "unknown",
        }
    }
}

/// Executable format family the running OS loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostOs {
    MacOs,
    Linux,
}

impl HostOs {
    pub const fn native() -> HostOs {
        if cfg!(target_os = "macos") {
            HostOs::MacOs
        } else {
            HostOs::Linux
        }
    }
}

/// Bytes of the file header read for [`check_architecture`] (enough for a
/// fat header with hundreds of slices).
const ARCH_HEADER_BYTES: u64 = 16 * 1024;

/// Check that `path` contains a slice for the running architecture
/// (Mach-O thin/fat on macOS, ELF machine on Linux). Gives a clear error for
/// e.g. an Intel-only plugin in native arm64 Swimble.
pub fn check_architecture(path: &Path) -> Result<(), HostError> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|e| load_err(path, e))?;
    let mut header = Vec::with_capacity(ARCH_HEADER_BYTES as usize);
    file.take(ARCH_HEADER_BYTES)
        .read_to_end(&mut header)
        .map_err(|e| load_err(path, e))?;
    check_image(&header, HostOs::native(), Arch::native()).map_err(|msg| load_err(path, msg))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Pure header check behind [`check_architecture`]; `Err` is the message.
pub fn check_image(header: &[u8], os: HostOs, native: Arch) -> Result<(), String> {
    if header.len() < 4 {
        return Err("not a plugin library (file too short)".into());
    }
    let magic = &header[0..4];
    let mismatch = |found: &[Arch]| -> String {
        let names: Vec<String> = found.iter().map(|a| a.label()).collect();
        match (found, native) {
            ([Arch::X86_64], Arch::Arm64) | ([Arch::X86, Arch::X86_64], Arch::Arm64) | ([Arch::X86_64, Arch::X86], Arch::Arm64) => {
                "Intel-only plugin cannot load in native arm64 Swimble (it contains only x86_64 code; ask the author for a universal or arm64 build, or run Swimble under Rosetta)".into()
            }
            ([Arch::Arm64], Arch::X86_64) => {
                "arm64-only plugin cannot load in Intel (x86_64) Swimble (ask the author for a universal or x86_64 build)".into()
            }
            _ => format!(
                "plugin is built for {} but Swimble runs as {}",
                names.join(" + "),
                native.label()
            ),
        }
    };
    // ELF
    if magic == b"\x7fELF" {
        if os == HostOs::MacOs {
            return Err("this is a Linux (ELF) library; it cannot load on macOS".into());
        }
        if header.len() < 20 {
            return Err("truncated ELF header".into());
        }
        let little = match header[5] {
            1 => true,
            2 => false,
            _ => return Err("invalid ELF data encoding".into()),
        };
        let raw = [header[18], header[19]];
        let machine = if little {
            u16::from_le_bytes(raw)
        } else {
            u16::from_be_bytes(raw)
        };
        let arch = Arch::from_elf_machine(machine);
        let e_type = if little {
            u16::from_le_bytes([header[16], header[17]])
        } else {
            u16::from_be_bytes([header[16], header[17]])
        };
        if e_type != 3 {
            return Err("ELF file is not a shared library".into());
        }
        if matches!(native, Arch::Other(_)) || arch == native {
            return Ok(());
        }
        return Err(mismatch(&[arch]));
    }
    let be = be32(header, 0).unwrap_or(0);
    // Mach-O fat (always big-endian header).
    if be == 0xcafe_babe || be == 0xcafe_babf {
        let wide = be == 0xcafe_babf;
        let n = be32(header, 4).unwrap_or(0);
        // 0xcafebabe is also the Java class file magic (n would be >= 45).
        if n == 0 || n > 32 {
            return Err("not a Mach-O universal library".into());
        }
        if os == HostOs::Linux {
            return Err("this is a macOS (Mach-O) library; it cannot load on Linux".into());
        }
        let stride = if wide { 32 } else { 20 };
        let mut found = Vec::new();
        for i in 0..n as usize {
            let cpu = be32(header, 8 + i * stride)
                .ok_or_else(|| "truncated Mach-O universal header".to_string())?;
            found.push(Arch::from_macho_cpu(cpu));
        }
        if matches!(native, Arch::Other(_)) || found.contains(&native) {
            return Ok(());
        }
        return Err(mismatch(&found));
    }
    // Mach-O thin, either byte order.
    let le = le32(header, 0).unwrap_or(0);
    let cpu = match (le, be) {
        (0xfeed_face | 0xfeed_facf, _) => le32(header, 4),
        (_, 0xfeed_face | 0xfeed_facf) => be32(header, 4),
        _ => None,
    };
    if le == 0xfeed_face || le == 0xfeed_facf || be == 0xfeed_face || be == 0xfeed_facf {
        if os == HostOs::Linux {
            return Err("this is a macOS (Mach-O) library; it cannot load on Linux".into());
        }
        let cpu = cpu.ok_or_else(|| "truncated Mach-O header".to_string())?;
        let arch = Arch::from_macho_cpu(cpu);
        if matches!(native, Arch::Other(_)) || arch == native {
            return Ok(());
        }
        return Err(mismatch(&[arch]));
    }
    Err(match os {
        HostOs::MacOs => "not a plugin library (no Mach-O header)".into(),
        HostOs::Linux => "not a plugin library (no ELF header)".into(),
    })
}

/// Timeout for the metadata reads of [`probe`] on plugin-main.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Validation load: open, resolve and read metadata without `mumble_init`.
pub fn probe(path: &Path) -> Result<(Arc<Library>, PluginSymbols, ProbeInfo), HostError> {
    let lib = open(path)?;
    let (kind, syms) = classify(&lib)?;
    let info = if kind == PluginKind::Legacy {
        let lib2 = Arc::clone(&lib);
        let legacy = super::dispatcher::plugin_main()
            .call_api_timeout(PROBE_TIMEOUT, move || super::legacy::load(&lib2))??;
        ProbeInfo {
            kind: Some(kind),
            name: legacy.name.clone(),
            description: (!legacy.description.is_empty()).then(|| legacy.description.clone()),
            features: Feature::POSITIONAL,
            ..Default::default()
        }
    } else {
        let read = move || read_metadata(&syms, kind);
        super::dispatcher::plugin_main().call_api_timeout(PROBE_TIMEOUT, read)?
    };
    Ok((lib, syms, info))
}

/// Call the plugin's metadata getters (no `mumble_init`).
fn read_metadata(syms: &PluginSymbols, kind: PluginKind) -> ProbeInfo {
    let opt_string = |f: Option<MumbleGetNameFn>| {
        // SAFETY: plugin exports with the documented signature.
        f.map(|f| unsafe { take_string(syms, f()) })
            .filter(|s| !s.is_empty())
    };
    ProbeInfo {
        kind: Some(kind),
        name: opt_string(syms.get_name).unwrap_or_default(),
        // SAFETY: as above.
        version: syms.get_version.map(|f| unsafe { f() }),
        author: opt_string(syms.get_author),
        description: opt_string(syms.get_description),
        api_version: syms.get_api_version.map(|f| unsafe { f() }),
        features: syms.features(),
        has_update_check: syms.has_update.is_some(),
    }
}

/// Copy a `MumbleStringWrapper` into a Rust string and release it through
/// `releaseResource` when `needsReleasing` is set. NULL yields `""`.
///
/// # Safety
/// `w` must come from `syms` and follow the Mumble string contract.
pub unsafe fn take_string(syms: &PluginSymbols, w: MumbleStringWrapper) -> String {
    let s = if w.data.is_null() {
        String::new()
    } else {
        let bytes = std::slice::from_raw_parts(w.data.cast::<u8>(), w.size);
        String::from_utf8_lossy(bytes).into_owned()
    };
    if w.needsReleasing && !w.data.is_null() {
        if let Some(release) = syms.release_resource {
            release(w.data.cast());
        }
    }
    s
}

/// Test helpers: compile the C/C++ fixture plugins under `tests/fixtures/`
/// into shared libraries (cached per variant for the whole test process;
/// libraries are never unloaded, so the files are never deleted).
#[cfg(test)]
pub(crate) mod fixtures {
    use parking_lot::Mutex;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::OnceLock;

    /// Shared-library extension of the platform.
    pub const LIB_EXT: &str = if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };

    fn out_dir() -> &'static Path {
        static DIR: OnceLock<PathBuf> = OnceLock::new();
        DIR.get_or_init(|| {
            tempfile::Builder::new()
                .prefix("swimble-fixtures-")
                .tempdir()
                .expect("fixture tempdir")
                .keep()
        })
    }

    /// Compile `tests/fixtures/<source>` with `defines` (`-D` values) into a
    /// fresh shared library named `<variant>.<ext>` and return its path.
    pub fn build(source: &str, variant: &str, defines: &[&str]) -> PathBuf {
        static BUILT: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();
        let built = BUILT.get_or_init(|| Mutex::new(HashMap::new()));
        let mut built = built.lock();
        if let Some(p) = built.get(variant) {
            return p.clone();
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cxx = source.ends_with(".cpp");
        let compiler = if cxx {
            std::env::var("CXX").unwrap_or_else(|_| "c++".into())
        } else {
            std::env::var("CC").unwrap_or_else(|_| "cc".into())
        };
        let out = out_dir().join(format!("lib{variant}.{LIB_EXT}"));
        let mut cmd = Command::new(compiler);
        cmd.arg(if cxx { "-std=c++17" } else { "-std=c11" }).args([
            "-Wall",
            "-Wextra",
            "-fPIC",
            "-fvisibility=hidden",
        ]);
        if cfg!(target_os = "macos") {
            cmd.args(["-dynamiclib", "-undefined", "dynamic_lookup"]);
        } else {
            cmd.arg("-shared");
        }
        for d in defines {
            cmd.arg(format!("-D{d}"));
        }
        let output = cmd
            .arg("-I")
            .arg(root.join("native"))
            .arg("-I")
            .arg(root.join("include"))
            .arg(root.join("tests/fixtures").join(source))
            .arg("-o")
            .arg(&out)
            .output()
            .expect("run compiler");
        assert!(
            output.status.success(),
            "compiling {source} ({variant}) failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        built.insert(variant.to_string(), out.clone());
        out
    }

    /// Copy `lib` to `dir/name` (a distinct file/inode).
    pub fn copy_to(lib: &Path, dir: &Path, name: &str) -> PathBuf {
        let dst = dir.join(name);
        std::fs::copy(lib, &dst).expect("copy fixture");
        dst
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_follows_mumble_rules() {
        let mut s = crate::plugin_host::testing::fake_symbols();
        assert_eq!(s.kind(), Some(PluginKind::Modern));
        s.swimble_abi_version = Some(crate::plugin_host::testing::fake_abi_version);
        assert_eq!(s.kind(), Some(PluginKind::Modern));
        s.swimble_attach = Some(crate::plugin_host::testing::fake_attach_refuse);
        assert_eq!(s.kind(), Some(PluginKind::Extension));
        s.release_resource = None;
        assert_eq!(s.kind(), None);
        assert_eq!(PluginSymbols::default().kind(), None);
    }

    use super::fixtures::{build, LIB_EXT};
    use crate::plugin_host::testing::fake_lock;

    fn call_i32(lib: &Library, name: &str) -> i32 {
        // SAFETY: fixture exports `int name(void)`.
        let f: unsafe extern "C" fn() -> i32 = unsafe { sym(lib.handle, name) }.expect(name);
        unsafe { f() }
    }

    #[test]
    fn open_missing_file_is_load_error() {
        match open(Path::new("/definitely/not/here.so")) {
            Err(HostError::Load(msg)) => assert!(msg.contains("/definitely/not/here.so")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn open_directory_and_garbage_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(open(dir.path()), Err(HostError::Load(_))));
        let junk = dir.path().join(format!("junk.{LIB_EXT}"));
        std::fs::write(&junk, b"this is not a library at all").unwrap();
        match open(&junk) {
            Err(HostError::Load(msg)) => assert!(msg.contains("not a plugin library"), "{msg}"),
            other => panic!("{other:?}"),
        }
        let empty = dir.path().join("empty.so");
        std::fs::write(&empty, b"").unwrap();
        assert!(matches!(open(&empty), Err(HostError::Load(_))));
    }

    #[test]
    fn open_is_once_per_realpath_and_inode() {
        let lib = build("probe_plugin.c", "probe_once", &["PLUGIN_NAME=\"Once\""]);
        let a = open(&lib).unwrap();
        // Same file through a symlink → same Library.
        let dir = tempfile::tempdir().unwrap().keep();
        let link = dir.join(format!("link.{LIB_EXT}"));
        std::os::unix::fs::symlink(&lib, &link).unwrap();
        let b = open(&link).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(a.realpath, std::fs::canonicalize(&lib).unwrap());
        assert_ne!(a.inode, 0);
        // Constructors ran exactly once and probe never calls init.
        assert_eq!(call_i32(&a, "fixture_ctor_calls"), 1);
        // A copy is a different file: a separate Library.
        let copy = super::fixtures::copy_to(&lib, &dir, &format!("copy.{LIB_EXT}"));
        let c = open(&copy).unwrap();
        assert!(!Arc::ptr_eq(&a, &c));
        assert_ne!(a.handle, c.handle);
    }

    #[test]
    fn replaced_file_at_loaded_path_asks_for_restart() {
        let dir = tempfile::tempdir().unwrap().keep();
        let path = dir.join(format!("libreplaced.{LIB_EXT}"));
        let v1 = build("probe_plugin.c", "probe_repl_v1", &["PLUGIN_NAME=\"V1\""]);
        let v2 = build("probe_plugin.c", "probe_repl_v2", &["PLUGIN_NAME=\"V2\""]);
        std::fs::copy(&v1, &path).unwrap();
        let first = open(&path).unwrap();
        // Replace with a new inode (like an installer would).
        let tmp = dir.join("tmp.bin");
        std::fs::copy(&v2, &tmp).unwrap();
        std::fs::rename(&tmp, &path).unwrap();
        match open(&path) {
            // glibc and dyld both hand back the image already loaded from
            // this path; that is reported, never silently reused.
            Err(HostError::Load(msg)) => assert!(msg.contains("restart Swimble"), "{msg}"),
            Ok(second) => {
                // A linker that really maps the new file is fine too.
                assert_ne!(second.handle, first.handle);
            }
            Err(e) => panic!("{e:?}"),
        }
    }

    #[test]
    fn resolve_modern_api_1_2_plugin() {
        let lib = open(&build("probe_plugin.c", "probe12", &["API_MINOR=2"])).unwrap();
        let (kind, s) = classify(&lib).unwrap();
        assert_eq!(kind, PluginKind::Modern);
        assert_eq!(s.kind(), Some(PluginKind::Modern));
        assert!(s.init.is_some() && s.get_version.is_some() && s.get_author.is_some());
        assert!(s.init_positional_data.is_some());
        assert!(s.fetch_positional_data.is_some());
        assert!(s.shutdown_positional_data.is_some());
        assert!(s.has_update.is_some());
        assert!(s.get_update_download_url.is_none());
        assert!(s.on_server_connected.is_none());
        assert!(s.swimble_abi_version.is_none() && s.swimble_attach.is_none());
        // Resolution never calls into the plugin.
        assert_eq!(call_i32(&lib, "fixture_init_calls"), 0);
        assert_eq!(resolve(&lib).unwrap().kind(), Some(PluginKind::Modern));
    }

    #[test]
    fn partial_positional_exports_are_dropped_like_mumble() {
        let lib = open(&build(
            "probe_plugin.c",
            "probe_partial_pa",
            &["PARTIAL_POSITIONAL"],
        ))
        .unwrap();
        let s = resolve(&lib).unwrap();
        assert_eq!(s.kind(), Some(PluginKind::Modern));
        assert!(s.init_positional_data.is_none());
        assert!(s.fetch_positional_data.is_none());
        assert!(s.shutdown_positional_data.is_none());
    }

    #[test]
    fn resolve_extension_plugin() {
        let lib = open(&build("probe_plugin.c", "probe_ext", &["WITH_SWIMBLE"])).unwrap();
        let (kind, s) = classify(&lib).unwrap();
        assert_eq!(kind, PluginKind::Extension);
        assert!(s.swimble_abi_version.is_some() && s.swimble_attach.is_some());
        // Only one of the two swimble exports → plain modern plugin.
        let lib = open(&build(
            "probe_plugin.c",
            "probe_half_ext",
            &["ONLY_ABI_VERSION"],
        ))
        .unwrap();
        let (kind, s) = classify(&lib).unwrap();
        assert_eq!(kind, PluginKind::Modern);
        assert!(s.swimble_abi_version.is_some() && s.swimble_attach.is_none());
    }

    #[test]
    fn missing_mandatory_export_without_legacy_entry_is_rejected() {
        let lib = open(&build(
            "probe_plugin.c",
            "probe_norelease",
            &["OMIT_RELEASE"],
        ))
        .unwrap();
        match classify(&lib) {
            Err(HostError::Load(msg)) => {
                assert!(msg.contains("mumble_releaseResource"), "{msg}");
                assert!(!msg.contains("mumble_init,"), "{msg}");
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(resolve(&lib), Err(HostError::Load(_))));
        assert!(matches!(
            probe(&build(
                "probe_plugin.c",
                "probe_norelease",
                &["OMIT_RELEASE"]
            )),
            Err(HostError::Load(_))
        ));
    }

    #[test]
    fn legacy_plugin_classifies_as_legacy() {
        let lib = open(&build("legacy_plugin.cpp", "legacy_cls", &[])).unwrap();
        let (kind, s) = classify(&lib).unwrap();
        assert_eq!(kind, PluginKind::Legacy);
        assert_eq!(s.kind(), None);
        assert!(s.init.is_none());
    }

    #[test]
    fn probe_reads_metadata_without_init() {
        let _g = fake_lock();
        for (variant, minor) in [("probe_api10", 0), ("probe_api12", 2)] {
            let path = build(
                "probe_plugin.c",
                variant,
                &[
                    &format!("API_MINOR={minor}"),
                    "PLUGIN_NAME=\"Probe Fixture\"",
                ],
            );
            let (lib, syms, info) = probe(&path).unwrap();
            assert_eq!(syms.kind(), Some(PluginKind::Modern));
            assert_eq!(info.kind, Some(PluginKind::Modern));
            assert_eq!(info.name, "Probe Fixture");
            assert_eq!(info.version, Some(MumbleVersion::new(2, 3, 4)));
            assert_eq!(info.author.as_deref(), Some("Fixture Author"));
            assert_eq!(info.description.as_deref(), Some("A fixture."));
            assert_eq!(info.api_version, Some(MumbleVersion::new(1, minor, 0)));
            assert_eq!(info.features, Feature::POSITIONAL | Feature::AUDIO);
            assert!(info.has_update_check);
            assert_eq!(
                call_i32(&lib, "fixture_init_calls"),
                0,
                "probe must not init"
            );
            // needsReleasing strings went back through releaseResource.
            assert_eq!(call_i32(&lib, "fixture_released"), 1);
        }
    }

    #[test]
    fn probe_extension_and_legacy() {
        let _g = fake_lock();
        let (_, _, info) = probe(&build("probe_plugin.c", "probe_ext", &["WITH_SWIMBLE"])).unwrap();
        assert_eq!(info.kind, Some(PluginKind::Extension));
        let (_, syms, info) = probe(&build("legacy_plugin.cpp", "legacy_probe", &[])).unwrap();
        assert_eq!(syms.kind(), None);
        assert_eq!(info.kind, Some(PluginKind::Legacy));
        assert_eq!(info.name, "Legacy Fixture \u{e9}");
        assert_eq!(info.description.as_deref(), Some("Legacy fixture plugin"));
        assert_eq!(info.features, Feature::POSITIONAL);
    }

    // -- architecture checks (pure, so every OS branch runs everywhere) --

    fn thin_macho(cpu: u32) -> Vec<u8> {
        let mut v = 0xfeed_facf_u32.to_le_bytes().to_vec();
        v.extend_from_slice(&cpu.to_le_bytes());
        v.extend_from_slice(&[0; 24]);
        v
    }

    fn fat_macho(cpus: &[u32], wide: bool) -> Vec<u8> {
        let mut v = if wide {
            0xcafe_babf_u32
        } else {
            0xcafe_babe_u32
        }
        .to_be_bytes()
        .to_vec();
        v.extend_from_slice(&(cpus.len() as u32).to_be_bytes());
        for cpu in cpus {
            v.extend_from_slice(&cpu.to_be_bytes());
            v.extend_from_slice(&[0; 4]); // subtype
            if wide {
                v.extend_from_slice(&[0; 24]);
            } else {
                v.extend_from_slice(&[0; 12]);
            }
        }
        v
    }

    fn elf(machine: u16, e_type: u16) -> Vec<u8> {
        let mut v = b"\x7fELF".to_vec();
        v.extend_from_slice(&[2, 1, 1, 0]); // 64-bit, little-endian
        v.extend_from_slice(&[0; 8]);
        v.extend_from_slice(&e_type.to_le_bytes());
        v.extend_from_slice(&machine.to_le_bytes());
        v.extend_from_slice(&[0; 44]);
        v
    }

    const X86_64: u32 = 0x0100_0007;
    const ARM64: u32 = 0x0100_000c;
    const MAC: HostOs = HostOs::MacOs;

    #[test]
    fn macho_thin_slices() {
        assert!(check_image(&thin_macho(ARM64), MAC, Arch::Arm64).is_ok());
        assert!(check_image(&thin_macho(X86_64), MAC, Arch::X86_64).is_ok());
        let e = check_image(&thin_macho(X86_64), MAC, Arch::Arm64).unwrap_err();
        assert!(
            e.starts_with("Intel-only plugin cannot load in native arm64 Swimble"),
            "{e}"
        );
        let e = check_image(&thin_macho(ARM64), MAC, Arch::X86_64).unwrap_err();
        assert!(
            e.starts_with("arm64-only plugin cannot load in Intel"),
            "{e}"
        );
        // 32-bit / PowerPC / big-endian header.
        let e = check_image(&thin_macho(7), MAC, Arch::Arm64).unwrap_err();
        assert!(e.contains("32-bit Intel"), "{e}");
        let mut ppc = 0xfeed_face_u32.to_be_bytes().to_vec();
        ppc.extend_from_slice(&18u32.to_be_bytes());
        let e = check_image(&ppc, MAC, Arch::X86_64).unwrap_err();
        assert!(e.contains("PowerPC"), "{e}");
        // Truncated thin header.
        assert!(check_image(&0xfeed_facf_u32.to_le_bytes(), MAC, Arch::Arm64).is_err());
    }

    #[test]
    fn macho_fat_slices() {
        let universal = fat_macho(&[X86_64, ARM64], false);
        assert!(check_image(&universal, MAC, Arch::Arm64).is_ok());
        assert!(check_image(&universal, MAC, Arch::X86_64).is_ok());
        let intel = fat_macho(&[X86_64, 7], false);
        let e = check_image(&intel, MAC, Arch::Arm64).unwrap_err();
        assert!(e.starts_with("Intel-only"), "{e}");
        assert!(check_image(&fat_macho(&[ARM64], true), MAC, Arch::Arm64).is_ok());
        let e = check_image(&fat_macho(&[X86_64], true), MAC, Arch::Arm64).unwrap_err();
        assert!(e.starts_with("Intel-only"), "{e}");
        // Truncated slice table, empty fat, and a Java class file.
        let mut cut = fat_macho(&[X86_64, ARM64], false);
        cut.truncate(20);
        assert!(check_image(&cut, MAC, Arch::Arm64)
            .unwrap_err()
            .contains("truncated"));
        assert!(check_image(&fat_macho(&[], false), MAC, Arch::Arm64).is_err());
        let mut java = 0xcafe_babe_u32.to_be_bytes().to_vec();
        java.extend_from_slice(&[0, 0, 0, 52]);
        assert!(check_image(&java, MAC, Arch::Arm64)
            .unwrap_err()
            .contains("not a Mach-O"));
    }

    #[test]
    fn os_family_mismatch() {
        let e = check_image(&elf(62, 3), MAC, Arch::X86_64).unwrap_err();
        assert!(e.contains("Linux (ELF)"), "{e}");
        let e = check_image(&thin_macho(X86_64), HostOs::Linux, Arch::X86_64).unwrap_err();
        assert!(e.contains("macOS (Mach-O)"), "{e}");
        let e = check_image(&fat_macho(&[X86_64], false), HostOs::Linux, Arch::X86_64).unwrap_err();
        assert!(e.contains("macOS (Mach-O)"), "{e}");
        assert!(check_image(b"MZ\x90\0", MAC, Arch::Arm64)
            .unwrap_err()
            .contains("no Mach-O"));
        assert!(check_image(b"MZ\x90\0", HostOs::Linux, Arch::X86_64)
            .unwrap_err()
            .contains("no ELF"));
        assert!(check_image(b"", HostOs::Linux, Arch::X86_64)
            .unwrap_err()
            .contains("too short"));
    }

    #[test]
    fn elf_machine_and_type() {
        let linux = HostOs::Linux;
        assert!(check_image(&elf(62, 3), linux, Arch::X86_64).is_ok());
        assert!(check_image(&elf(183, 3), linux, Arch::Arm64).is_ok());
        let e = check_image(&elf(62, 3), linux, Arch::Arm64).unwrap_err();
        assert!(e.contains("x86_64"), "{e}");
        assert!(check_image(&elf(62, 2), linux, Arch::X86_64)
            .unwrap_err()
            .contains("not a shared library"));
        assert!(check_image(&elf(62, 3)[..12], linux, Arch::X86_64)
            .unwrap_err()
            .contains("truncated"));
        let mut bad = elf(62, 3);
        bad[5] = 9;
        assert!(check_image(&bad, linux, Arch::X86_64).is_err());
    }

    #[test]
    fn real_fixture_passes_native_check() {
        let lib = build("probe_plugin.c", "probe_arch", &[]);
        check_architecture(&lib).unwrap();
        assert!(check_architecture(Path::new("/no/such/lib.so")).is_err());
    }
}
