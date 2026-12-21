//! Test support shared by unit tests, integration tests and later stages.
//! Not part of the stable API (`#[doc(hidden)]`).
//!
//! * [`FakeConnection`] — a [`HostConnection`] with a settable snapshot that
//!   records every call.
//! * Fake plugin exports ([`fake_symbols`], [`fake_activation`]) — Rust
//!   `extern "C"` functions standing in for a Mumble plugin; they append to a
//!   global log ([`fake_log_take`]). Tests using them must hold
//!   [`fake_lock`] because the fakes share global state.
//! * [`RecordingDelegate`] — a [`PluginUiDelegate`] that records calls.
//! * [`c_layout`] — compiles a C fixture against a header and compares
//!   `sizeof`/`offsetof` output with Rust values.

use super::binding::BindingPolicy;
use super::connections::{ConnSnapshot, HostConnection, ServerAction, TextTarget};
use super::ext::abi::*;
use super::ids::PluginId;
use super::loader::PluginSymbols;
use super::mumble_ffi::*;
use super::{Activation, HostError, PluginUiDelegate};
use parking_lot::{Mutex, MutexGuard};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, AtomicPtr, AtomicUsize, Ordering};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// FakeConnection
// ---------------------------------------------------------------------------

/// A call made on a [`FakeConnection`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FakeCall {
    SendPluginData {
        receivers: Vec<u32>,
        data: Vec<u8>,
        data_id: String,
    },
    SendTextMessage {
        target: TextTarget,
        html: String,
    },
    RequestUserMove {
        session: u32,
        channel: i32,
        password: Option<String>,
    },
    SetSelfMute(bool),
    SetSelfDeaf(bool),
    SetComment(String),
    ServerAction {
        plugin: PluginId,
        request: u64,
        action: ServerAction,
    },
    SetTokens(Vec<String>),
    SetPluginContext {
        context: Vec<u8>,
        identity: String,
    },
}

/// In-memory [`HostConnection`].
#[derive(Default)]
pub struct FakeConnection {
    snapshot: Mutex<Arc<ConnSnapshot>>,
    calls: Mutex<Vec<FakeCall>>,
    /// When set, every mutating call fails with this error.
    pub fail_with: Mutex<Option<HostError>>,
}

impl FakeConnection {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Mutate the snapshot (copy-on-write).
    pub fn update(&self, f: impl FnOnce(&mut ConnSnapshot)) {
        let mut guard = self.snapshot.lock();
        let mut next = ConnSnapshot::clone(&guard);
        f(&mut next);
        *guard = Arc::new(next);
    }

    /// Calls recorded so far.
    pub fn calls(&self) -> Vec<FakeCall> {
        self.calls.lock().clone()
    }

    fn record(&self, call: FakeCall) -> Result<(), HostError> {
        if let Some(e) = self.fail_with.lock().clone() {
            return Err(e);
        }
        self.calls.lock().push(call);
        Ok(())
    }
}

impl HostConnection for FakeConnection {
    fn snapshot(&self) -> Arc<ConnSnapshot> {
        Arc::clone(&self.snapshot.lock())
    }
    fn send_plugin_data(
        &self,
        receivers: &[u32],
        data: &[u8],
        data_id: &str,
    ) -> Result<(), HostError> {
        self.record(FakeCall::SendPluginData {
            receivers: receivers.to_vec(),
            data: data.to_vec(),
            data_id: data_id.to_string(),
        })
    }
    fn send_text_message(&self, target: &TextTarget, html: &str) -> Result<(), HostError> {
        self.record(FakeCall::SendTextMessage {
            target: target.clone(),
            html: html.to_string(),
        })
    }
    fn request_user_move(
        &self,
        session: u32,
        channel: i32,
        password: Option<&str>,
    ) -> Result<(), HostError> {
        self.record(FakeCall::RequestUserMove {
            session,
            channel,
            password: password.map(str::to_string),
        })
    }
    fn set_self_mute(&self, muted: bool) -> Result<(), HostError> {
        self.record(FakeCall::SetSelfMute(muted))
    }
    fn set_self_deaf(&self, deafened: bool) -> Result<(), HostError> {
        self.record(FakeCall::SetSelfDeaf(deafened))
    }
    fn set_comment(&self, html: String) -> Result<(), HostError> {
        self.record(FakeCall::SetComment(html))
    }
    fn perform_server_action(
        &self,
        plugin: PluginId,
        request: u64,
        action: ServerAction,
    ) -> Result<(), HostError> {
        self.record(FakeCall::ServerAction {
            plugin,
            request,
            action,
        })
    }
    fn set_tokens(&self, tokens: Vec<String>) -> Result<(), HostError> {
        self.record(FakeCall::SetTokens(tokens))
    }
    fn set_plugin_context(&self, context: Vec<u8>, identity: String) -> Result<(), HostError> {
        self.record(FakeCall::SetPluginContext { context, identity })
    }
}

// ---------------------------------------------------------------------------
// Fake plugin exports
// ---------------------------------------------------------------------------

static FAKE_LOCK: Mutex<()> = Mutex::new(());
static FAKE_LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// The API table pointer the fake plugin received (`MumbleAPI_v_1_2_x` or v1.0).
pub static FAKE_API: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
/// Minor API version `mumble_getAPIVersion` reports (default 2).
pub static FAKE_API_MINOR: AtomicI32 = AtomicI32::new(2);
/// Value `mumble_init` returns (default `MUMBLE_EC_OK`).
pub static FAKE_INIT_RESULT: AtomicI32 = AtomicI32::new(ErrorCode::OK);
/// Number of `on_detach` calls of the accepting fake extension.
pub static FAKE_DETACH_CALLS: AtomicUsize = AtomicUsize::new(0);

/// Serialize tests that use the global fakes; clears the log.
pub fn fake_lock() -> MutexGuard<'static, ()> {
    let g = FAKE_LOCK.lock();
    FAKE_LOG.lock().clear();
    g
}

fn log(s: String) {
    FAKE_LOG.lock().push(s);
}

/// Take and clear the fake plugin's call log.
pub fn fake_log_take() -> Vec<String> {
    std::mem::take(&mut *FAKE_LOG.lock())
}

const FAKE_NAME: &str = "Fake Plugin";

unsafe extern "C" fn fake_init(id: mumble_plugin_id_t) -> mumble_error_t {
    let api = FAKE_API.load(Ordering::SeqCst) as *const MumbleAPI_v_1_2_x;
    let mut conn: mumble_connection_t = -1;
    let code = if api.is_null() {
        -100
    } else {
        ((*api).getActiveServerConnection)(id, &mut conn)
    };
    log(format!("init:{id}:active={code}:{conn}"));
    FAKE_INIT_RESULT.load(Ordering::SeqCst)
}
unsafe extern "C" fn fake_shutdown() {
    log("shutdown".into());
}
unsafe extern "C" fn fake_get_name() -> MumbleStringWrapper {
    MumbleStringWrapper {
        data: FAKE_NAME.as_ptr().cast(),
        size: FAKE_NAME.len(),
        needsReleasing: false,
    }
}
unsafe extern "C" fn fake_get_api_version() -> MumbleVersion {
    log("getAPIVersion".into());
    MumbleVersion::new(1, FAKE_API_MINOR.load(Ordering::SeqCst), 0)
}
unsafe extern "C" fn fake_register(api: *mut c_void) {
    FAKE_API.store(api, Ordering::SeqCst);
    log("registerAPIFunctions".into());
}
unsafe extern "C" fn fake_release(_p: *const c_void) {}
unsafe extern "C" fn fake_set_info(m: MumbleVersion, a: MumbleVersion, min: MumbleVersion) {
    log(format!(
        "setMumbleInfo:{}.{}.{}/{}.{}.{}/{}.{}.{}",
        m.major, m.minor, m.patch, a.major, a.minor, a.patch, min.major, min.minor, min.patch
    ));
}
unsafe extern "C" fn fake_connected(c: mumble_connection_t) {
    log(format!("connected:{c}"));
}
unsafe extern "C" fn fake_synchronized(c: mumble_connection_t) {
    log(format!("synchronized:{c}"));
}
unsafe extern "C" fn fake_disconnected(c: mumble_connection_t) {
    log(format!("disconnected:{c}"));
}
unsafe extern "C" fn fake_user_added(c: mumble_connection_t, u: mumble_userid_t) {
    log(format!("userAdded:{c}:{u}"));
}
unsafe extern "C" fn fake_channel_added(c: mumble_connection_t, ch: mumble_channelid_t) {
    log(format!("channelAdded:{c}:{ch}"));
}
unsafe extern "C" fn fake_channel_entered(
    c: mumble_connection_t,
    u: mumble_userid_t,
    prev: mumble_channelid_t,
    new: mumble_channelid_t,
) {
    log(format!("channelEntered:{c}:{u}:{prev}:{new}"));
}
unsafe extern "C" fn fake_receive_data(
    c: mumble_connection_t,
    sender: mumble_userid_t,
    data: *const u8,
    len: usize,
    id: *const std::ffi::c_char,
) -> bool {
    let bytes = std::slice::from_raw_parts(data, len);
    let id = std::ffi::CStr::from_ptr(id).to_string_lossy();
    log(format!("receiveData:{c}:{sender}:{id}:{}", bytes.len()));
    true
}
unsafe extern "C" fn fake_key_event(code: u32, pressed: bool) {
    log(format!("key:{code}:{pressed}"));
}

/// `swimble_plugin_abi_version` returning the current ABI.
pub unsafe extern "C" fn fake_abi_version() -> u32 {
    SWIMBLE_EXT_ABI_VERSION
}

unsafe extern "C" fn fake_on_detach(_ud: *mut c_void) {
    FAKE_DETACH_CALLS.fetch_add(1, Ordering::SeqCst);
}

/// Logs `ev:<kind>:<conn>:<id>:<value>:<json>` for every extension event.
unsafe extern "C" fn fake_on_host_event(_ud: *mut c_void, ev: *const SwimbleEvent) {
    let ev = &*ev;
    let json = ev.json.as_str().unwrap_or("<invalid>");
    log(format!(
        "ev:{}:{}:{}:{}:{json}",
        ev.kind, ev.connection, ev.id, ev.value
    ));
}

/// `swimble_plugin_attach` that accepts and requests UI|STORAGE.
pub unsafe extern "C" fn fake_attach_accept(
    host: *const SwimbleHostV1,
    out: *mut SwimblePluginV1,
) -> i32 {
    if host.is_null() || out.is_null() || (*host).struct_size < struct_size_of::<SwimbleHostV1>() {
        return SWIMBLE_INVALID_ARG;
    }
    let cap = (*out).struct_size;
    (*out).struct_size = cap.min(struct_size_of::<SwimblePluginV1>());
    (*out).abi = SWIMBLE_EXT_ABI_VERSION;
    (*out).requested_caps = SWIMBLE_CAP_UI | SWIMBLE_CAP_STORAGE;
    (*out).on_host_event = Some(fake_on_host_event);
    (*out).on_detach = Some(fake_on_detach);
    SWIMBLE_OK
}

/// `swimble_plugin_attach` that declines.
pub unsafe extern "C" fn fake_attach_refuse(
    _host: *const SwimbleHostV1,
    _out: *mut SwimblePluginV1,
) -> i32 {
    SWIMBLE_UNSUPPORTED
}

/// A complete modern-plugin symbol table backed by the fakes above.
pub fn fake_symbols() -> PluginSymbols {
    PluginSymbols {
        init: Some(fake_init),
        shutdown: Some(fake_shutdown),
        get_name: Some(fake_get_name),
        get_api_version: Some(fake_get_api_version),
        register_api_functions: Some(fake_register),
        release_resource: Some(fake_release),
        set_mumble_info: Some(fake_set_info),
        on_server_connected: Some(fake_connected),
        on_server_synchronized: Some(fake_synchronized),
        on_server_disconnected: Some(fake_disconnected),
        on_user_added: Some(fake_user_added),
        on_channel_added: Some(fake_channel_added),
        on_channel_entered: Some(fake_channel_entered),
        on_receive_data: Some(fake_receive_data),
        on_key_event: Some(fake_key_event),
        ..Default::default()
    }
}

/// An [`Activation`] for the fake plugin under `key` that also exports the
/// accepting Swimble extension symbols, with `caps` granted.
pub fn fake_extension_activation(key: &str, caps: u64) -> Activation {
    let mut a = fake_activation(key);
    a.symbols.swimble_abi_version = Some(fake_abi_version);
    a.symbols.swimble_attach = Some(fake_attach_accept);
    a.extension_allowed = true;
    a.granted_caps = caps;
    a
}

/// An [`Activation`] for the fake plugin under `key`.
pub fn fake_activation(key: &str) -> Activation {
    Activation {
        key: key.to_string(),
        path: PathBuf::from(format!("/fake/{key}.so")),
        symbols: fake_symbols(),
        library: None,
        granted_caps: 0,
        extension_allowed: false,
        positional_enabled: true,
        keyboard_enabled: false,
        audio_hooks_enabled: true,
        binding: BindingPolicy::BoundConnection,
        follow_focus: false,
    }
}

// ---------------------------------------------------------------------------
// RecordingDelegate
// ---------------------------------------------------------------------------

/// A [`PluginUiDelegate`] that records every call as a string.
#[derive(Default)]
pub struct RecordingDelegate {
    pub calls: Mutex<Vec<String>>,
    /// Keychain contents keyed by `service/account`.
    pub keychain: Mutex<std::collections::HashMap<String, String>>,
}

impl RecordingDelegate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
    fn rec(&self, s: String) {
        self.calls.lock().push(s);
    }
    /// Take and clear the recorded calls.
    pub fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock())
    }
}

impl PluginUiDelegate for RecordingDelegate {
    fn plugins_changed(&self) {
        self.rec("plugins_changed".into())
    }
    fn ui_tree_changed(&self, plugin_key: String, slot: String, json: String) {
        self.rec(format!("ui_tree_changed:{plugin_key}:{slot}:{json}"))
    }
    fn open_window(&self, plugin_key: String, window_id: String, options_json: String) {
        self.rec(format!(
            "open_window:{plugin_key}:{window_id}:{options_json}"
        ))
    }
    fn close_window(&self, plugin_key: String, window_id: String) {
        self.rec(format!("close_window:{plugin_key}:{window_id}"))
    }
    fn show_prompt(&self, plugin_key: String, request: u64, json: String) {
        self.rec(format!("show_prompt:{plugin_key}:{request}:{json}"))
    }
    fn cancel_prompt(&self, plugin_key: String, request: u64) {
        self.rec(format!("cancel_prompt:{plugin_key}:{request}"))
    }
    fn post_notification(&self, plugin_key: String, json: String) {
        self.rec(format!("post_notification:{plugin_key}:{json}"))
    }
    fn post_chat_line(&self, conn: i32, plugin_key: String, html: String) {
        self.rec(format!("post_chat_line:{conn}:{plugin_key}:{html}"))
    }
    fn post_chat_card(&self, conn: i32, plugin_key: String, json: String) {
        self.rec(format!("post_chat_card:{conn}:{plugin_key}:{json}"))
    }
    fn play_sample(&self, path: String, volume: f32) -> bool {
        self.rec(format!("play_sample:{path}:{volume}"));
        true
    }
    fn keychain_get(&self, service: String, account: String) -> Option<String> {
        self.keychain
            .lock()
            .get(&format!("{service}/{account}"))
            .cloned()
    }
    fn keychain_set(&self, service: String, account: String, value: Option<String>) -> bool {
        let key = format!("{service}/{account}");
        let mut kc = self.keychain.lock();
        match value {
            Some(v) => kc.insert(key, v),
            None => kc.remove(&key),
        };
        true
    }
    fn verify_code_signature(&self, path: String) -> Option<String> {
        self.rec(format!("verify_code_signature:{path}"));
        None
    }
    fn apply_setting(&self, key: String, value_json: String) {
        self.rec(format!("apply_setting:{key}:{value_json}"))
    }
    fn settings_schema_changed(&self, plugin_key: String, json: String) {
        self.rec(format!("settings_schema_changed:{plugin_key}:{json}"))
    }
    fn shortcuts_changed(&self, plugin_key: String, json: String) {
        self.rec(format!("shortcuts_changed:{plugin_key}:{json}"))
    }
    fn capture_request(&self, plugin_key: String, stream: u64, json: String) {
        self.rec(format!("capture_request:{plugin_key}:{stream}:{json}"))
    }
    fn capture_stop(&self, plugin_key: String, stream: u64) {
        self.rec(format!("capture_stop:{plugin_key}:{stream}"))
    }
    fn set_capture_chip(&self, plugin_key: String, json: String, active: bool) {
        self.rec(format!("set_capture_chip:{plugin_key}:{json}:{active}"))
    }
    fn surface_created(&self, plugin_key: String, surface: u64, conn: i32, json: String) {
        self.rec(format!(
            "surface_created:{plugin_key}:{surface}:{conn}:{json}"
        ))
    }
    fn chat_commands_changed(&self) {
        self.rec("chat_commands_changed".into())
    }
    fn request_bind(&self, plugin_key: String, conn: i32) {
        self.rec(format!("request_bind:{plugin_key}:{conn}"))
    }
    fn request_permissions(
        &self,
        plugin_key: String,
        request: u64,
        caps: Vec<String>,
        reason: String,
    ) {
        self.rec(format!(
            "request_permissions:{plugin_key}:{request}:{}:{reason}",
            caps.join(",")
        ))
    }
    fn surface_ended(&self, plugin_key: String, surface: u64) {
        self.rec(format!("surface_ended:{plugin_key}:{surface}"))
    }
    fn plugin_action_attributed(&self, plugin_key: String, conn: i32, summary: String) {
        self.rec(format!(
            "plugin_action_attributed:{plugin_key}:{conn}:{summary}"
        ))
    }
    fn open_url(&self, url: String) -> bool {
        self.rec(format!("open_url:{url}"));
        true
    }
}

// ---------------------------------------------------------------------------
// C layout comparison
// ---------------------------------------------------------------------------

/// C layout comparison helpers.
pub mod c_layout {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::process::Command;

    /// `(key, value)` pairs: `"Type"` → size, `"Type.field"` → offset,
    /// `"#CONST"` → value.
    pub type Layout = Vec<(String, usize)>;

    /// Compile `tests/fixtures/<fixture>` with `cc` (include dirs relative to
    /// the crate root), run it and assert that its output equals `expected`
    /// exactly (same keys, same values).
    pub fn compare_layout(fixture: &str, include_dirs: &[&str], expected: &Layout) {
        compare_layout_with_strings(fixture, include_dirs, expected, &[]);
    }

    /// [`compare_layout`] plus string constants: the fixture prints
    /// `$NAME value` lines, which must equal `strings` exactly.
    pub fn compare_layout_with_strings(
        fixture: &str,
        include_dirs: &[&str],
        expected: &Layout,
        strings: &[(&str, &str)],
    ) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("layout");
        let mut cmd = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()));
        cmd.arg("-std=c11").arg("-Wall");
        for inc in include_dirs {
            cmd.arg("-I").arg(root.join(inc));
        }
        let status = cmd
            .arg(root.join("tests/fixtures").join(fixture))
            .arg("-o")
            .arg(&exe)
            .status()
            .expect("run cc");
        assert!(status.success(), "compiling {fixture} failed");
        let out = Command::new(&exe).output().expect("run layout program");
        assert!(out.status.success());
        let text = String::from_utf8(out.stdout).expect("utf8");
        let c: BTreeMap<String, usize> = text
            .lines()
            .filter(|l| !l.starts_with('$'))
            .filter_map(|l| {
                let (k, v) = l.rsplit_once(' ')?;
                Some((k.to_string(), v.parse().ok()?))
            })
            .collect();
        let c_strings: BTreeMap<&str, &str> = text
            .lines()
            .filter_map(|l| l.strip_prefix('$')?.split_once(' '))
            .collect();
        let rust_strings: BTreeMap<&str, &str> = strings.iter().copied().collect();
        let rust: BTreeMap<String, usize> = expected.iter().cloned().collect();
        let mut problems = Vec::new();
        if c_strings != rust_strings {
            problems.push(format!(
                "string constants differ:\n  C:    {c_strings:?}\n  Rust: {rust_strings:?}"
            ));
        }
        for (k, v) in &rust {
            match c.get(k) {
                None => problems.push(format!("{k}: missing in C output")),
                Some(cv) if cv != v => problems.push(format!("{k}: C {cv} != Rust {v}")),
                _ => {}
            }
        }
        for k in c.keys() {
            if !rust.contains_key(k) {
                problems.push(format!("{k}: not checked on the Rust side"));
            }
        }
        assert!(
            problems.is_empty(),
            "layout mismatch:\n{}",
            problems.join("\n")
        );
    }

    /// Compile `tests/fixtures/<fixture>` without linking (`-fsyntax-only`)
    /// with the given language flags plus `-Wall -Wextra -Werror`; panics with
    /// the compiler output on failure. `compiler` defaults to `cc`/`c++` via
    /// `CC`/`CXX`.
    pub fn compile_check(fixture: &str, include_dirs: &[&str], cxx: bool, flags: &[&str]) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let compiler = if cxx {
            std::env::var("CXX").unwrap_or_else(|_| "c++".into())
        } else {
            std::env::var("CC").unwrap_or_else(|_| "cc".into())
        };
        let mut cmd = Command::new(compiler);
        cmd.args(["-fsyntax-only", "-Wall", "-Wextra", "-Werror"])
            .args(flags);
        for inc in include_dirs {
            cmd.arg("-I").arg(root.join(inc));
        }
        let out = cmd
            .arg(root.join("tests/fixtures").join(fixture))
            .output()
            .expect("run compiler");
        assert!(
            out.status.success(),
            "compiling {fixture} with {flags:?} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // -- function signatures ------------------------------------------------

    /// Function-pointer field and function signatures declared by a C file,
    /// read from clang's JSON AST and normalised to Rust spelling:
    /// `"Struct.field"` → `"fn(*const c_void, u32) -> i32"` for every
    /// function-pointer field and `"fn name"` → same for every function
    /// declaration. Returns `None` (after printing a notice) when `clang` is
    /// not installed; set `CLANG` to override the binary.
    pub fn c_signatures(fixture: &str, include_dirs: &[&str]) -> Option<BTreeMap<String, String>> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let clang = std::env::var("CLANG").unwrap_or_else(|_| "clang".into());
        let mut cmd = Command::new(&clang);
        cmd.args([
            "-x",
            "c",
            "-std=c11",
            "-fsyntax-only",
            "-Xclang",
            "-ast-dump=json",
        ]);
        for inc in include_dirs {
            cmd.arg("-I").arg(root.join(inc));
        }
        let out = match cmd.arg(root.join("tests/fixtures").join(fixture)).output() {
            Ok(o) => o,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("{clang} not found; skipping signature check of {fixture}");
                return None;
            }
            Err(e) => panic!("run {clang}: {e}"),
        };
        assert!(
            out.status.success(),
            "clang failed on {fixture}:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let ast: serde_json::Value = serde_json::from_slice(&out.stdout).expect("clang AST JSON");
        let mut sigs = BTreeMap::new();
        collect(&ast, None, &mut sigs);
        Some(sigs)
    }

    fn collect(node: &serde_json::Value, record: Option<&str>, out: &mut BTreeMap<String, String>) {
        let kind = node["kind"].as_str().unwrap_or("");
        let name = node["name"].as_str();
        let qual = node["type"]["qualType"].as_str();
        match (kind, name, qual) {
            ("FieldDecl", Some(n), Some(q)) if q.contains("(*)") => {
                if let (Some(r), Some(sig)) = (record, c_fn_type(q)) {
                    out.insert(format!("{r}.{n}"), sig);
                }
            }
            ("FunctionDecl", Some(n), Some(q)) => {
                if let Some(sig) = c_fn_type(q) {
                    out.insert(format!("fn {n}"), sig);
                }
            }
            _ => {}
        }
        let record = if kind == "RecordDecl" {
            name.or(record)
        } else {
            record
        };
        if let Some(inner) = node["inner"].as_array() {
            for child in inner {
                collect(child, record, out);
            }
        }
    }

    /// `"R (*)(A, B)"` or `"R (A, B)"` → `"fn(A', B') -> R'"`.
    fn c_fn_type(q: &str) -> Option<String> {
        let (ret, rest) = match q.find("(*)") {
            Some(i) => (&q[..i], &q[i + 3..]),
            None => (&q[..q.find('(')?], &q[q.find('(')?..]),
        };
        let params = rest.trim().strip_prefix('(')?.strip_suffix(')')?;
        let params: Vec<String> = if params.trim().is_empty() || params.trim() == "void" {
            Vec::new()
        } else {
            params.split(',').map(|p| c_type(p.trim())).collect()
        };
        let ret = c_type(ret.trim());
        let mut sig = format!("fn({})", params.join(", "));
        if ret != "()" {
            sig.push_str(&format!(" -> {ret}"));
        }
        Some(sig)
    }

    /// One C type (no function types) in Rust spelling.
    fn c_type(t: &str) -> String {
        let t = t.replace("struct ", "").replace("enum ", "");
        let first_star = t.find('*').unwrap_or(t.len());
        let base = t[..first_star].trim();
        let (base_const, base) = match base.strip_prefix("const ") {
            Some(b) => (true, b.trim()),
            None => match base.strip_suffix(" const") {
                Some(b) => (true, b.trim()),
                None => (false, base),
            },
        };
        let pointer = first_star < t.len();
        let mut rust = if base == "void" && pointer {
            "c_void".to_string()
        } else {
            c_base(base)
        };
        let mut pointee_const = base_const;
        for star in t[first_star..].split('*').skip(1) {
            rust = format!("*{} {rust}", if pointee_const { "const" } else { "mut" });
            pointee_const = star.trim() == "const";
        }
        rust
    }

    fn c_base(base: &str) -> String {
        let c_char = std::any::type_name::<std::ffi::c_char>();
        match base {
            "void" => "()",
            "_Bool" | "bool" => "bool",
            "char" => c_char,
            "float" => "f32",
            "double" => "f64",
            "uint8_t" => "u8",
            "uint16_t" => "u16",
            "uint32_t" | "unsigned int" => "u32",
            "uint64_t" => "u64",
            "int16_t" | "short" => "i16",
            "int32_t" | "int" => "i32",
            "int64_t" => "i64",
            "size_t" => "usize",
            "swimble_status_t"
            | "mumble_error_t"
            | "mumble_connection_t"
            | "mumble_channelid_t"
            | "mumble_talking_state_t"
            | "mumble_transmission_mode_t"
            | "mumble_settings_key_t"
            | "mumble_keycode_t"
            | "Mumble_ErrorCode" => "i32",
            "mumble_userid_t" | "mumble_plugin_id_t" => "u32",
            "mumble_version_t" => "MumbleVersion",
            other => return other.to_string(),
        }
        .to_string()
    }

    /// `std::any::type_name` of a Rust fn-pointer type (optionally wrapped in
    /// `Option`) in the same normalised spelling as [`c_signatures`].
    pub fn rust_fn_type(type_name: &str) -> String {
        let mut t = type_name.trim();
        if let Some(inner) = t
            .strip_prefix("core::option::Option<")
            .and_then(|r| r.strip_suffix('>'))
        {
            t = inner;
        }
        let t = t
            .replace("unsafe extern \"C\" ", "")
            .replace("extern \"C\" ", "");
        // Drop module paths: `a::b::Type` → `Type`.
        let mut out = String::with_capacity(t.len());
        let mut word = String::new();
        for ch in t.chars() {
            if ch.is_alphanumeric() || ch == '_' || ch == ':' {
                word.push(ch);
            } else {
                out.push_str(word.rsplit("::").next().unwrap_or(""));
                word.clear();
                out.push(ch);
            }
        }
        out.push_str(word.rsplit("::").next().unwrap_or(""));
        out
    }

    /// `type_name` of a struct field, given an accessor closure.
    pub fn field_type_name<S, F>(_: fn(&S) -> &F) -> &'static str {
        std::any::type_name::<F>()
    }

    /// Assert that every `(key, rust type_name)` matches the C signature of
    /// the same key, and that every C function-pointer field of the listed
    /// structs is checked.
    pub fn compare_signatures(
        c: &BTreeMap<String, String>,
        structs: &[&str],
        rust: &[(String, &'static str)],
    ) {
        let mut problems = Vec::new();
        for (key, tn) in rust {
            let r = rust_fn_type(tn);
            match c.get(key) {
                None => problems.push(format!("{key}: not found in C")),
                Some(cs) if *cs != r => problems.push(format!("{key}:\n  C:    {cs}\n  Rust: {r}")),
                _ => {}
            }
        }
        for key in c.keys() {
            let in_struct = structs
                .iter()
                .any(|s| key.strip_prefix(s).is_some_and(|r| r.starts_with('.')));
            if in_struct && !rust.iter().any(|(k, _)| k == key) {
                problems.push(format!("{key}: not checked on the Rust side"));
            }
        }
        assert!(
            problems.is_empty(),
            "signature mismatch:\n{}",
            problems.join("\n")
        );
    }
}
