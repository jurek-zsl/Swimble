//! Mumble API v1.0/v1.2 conformance through a real C plugin.
//!
//! `tests/fixtures/api_probe.c` is compiled with `cc` into a shared library
//! (once per API version), opened with `dlopen` and activated through the
//! global plugin manager against a `FakeConnection`. The plugin calls the API
//! table re-entrantly from `mumble_init` and from callbacks on plugin-main,
//! and from foreign threads (including the 800 ms timeout path), and logs
//! every result; the tests compare those logs and the side effects.

use mumble_core::plugin_host::api_v1::{api_table_v1_2, ApiTable};
use mumble_core::plugin_host::binding::BindingPolicy;
use mumble_core::plugin_host::connections::{
    BlobState, ConnId, HostConnection, SnapChannel, SnapUser,
};
use mumble_core::plugin_host::events::HostEvent;
use mumble_core::plugin_host::host_mirror::HostMirror;
use mumble_core::plugin_host::loader::PluginSymbols;
use mumble_core::plugin_host::mumble_ffi::*;
use mumble_core::plugin_host::testing::{self, FakeCall, FakeConnection, RecordingDelegate};
use mumble_core::plugin_host::{manager, Activation, LoadedPlugin, PluginUiDelegate};
use parking_lot::MutexGuard;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- fixture build

fn build_fixture(minor: i32) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir =
        std::env::temp_dir().join(format!("swimble-api-probe-{}-{minor}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("fixture dir");
    let ext = if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    let out = dir.join(format!("libapi_probe_{minor}.{ext}"));
    let mut cmd = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()));
    cmd.args(["-std=c11", "-D_POSIX_C_SOURCE=200809L", "-Wall", "-fPIC"]);
    if cfg!(target_os = "macos") {
        cmd.arg("-dynamiclib");
    } else {
        cmd.arg("-shared");
    }
    let status = cmd
        .arg(format!("-DMUMBLE_PLUGIN_API_MINOR_MACRO={minor}"))
        .arg("-I")
        .arg(root.join("native"))
        .arg(root.join("tests/fixtures/api_probe.c"))
        .arg("-o")
        .arg(&out)
        .arg("-lpthread")
        .status()
        .expect("run cc");
    assert!(
        status.success(),
        "compiling api_probe.c (API 1.{minor}) failed"
    );
    out
}

/// An opened fixture library (never closed).
struct Lib {
    handle: usize,
    path: PathBuf,
}

impl Lib {
    fn open(path: PathBuf) -> Lib {
        let c = CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: plain dlopen of a library we just built.
        let handle = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        assert!(!handle.is_null(), "dlopen {}", path.display());
        Lib {
            handle: handle as usize,
            path,
        }
    }

    /// Resolve `name` as a function pointer of type `F`.
    fn sym<F: Copy>(&self, name: &str) -> Option<F> {
        assert_eq!(std::mem::size_of::<F>(), std::mem::size_of::<*mut c_void>());
        let c = CString::new(name).unwrap();
        // SAFETY: dlsym on a live handle; F is a function pointer type of the
        // documented signature.
        unsafe {
            let p = libc::dlsym(self.handle as *mut c_void, c.as_ptr());
            if p.is_null() {
                None
            } else {
                Some(std::mem::transmute_copy::<*mut c_void, F>(&p))
            }
        }
    }

    fn symbols(&self) -> PluginSymbols {
        PluginSymbols {
            init: self.sym("mumble_init"),
            shutdown: self.sym("mumble_shutdown"),
            get_name: self.sym("mumble_getName"),
            get_api_version: self.sym("mumble_getAPIVersion"),
            register_api_functions: self.sym("mumble_registerAPIFunctions"),
            release_resource: self.sym("mumble_releaseResource"),
            on_user_added: self.sym("mumble_onUserAdded"),
            ..Default::default()
        }
    }

    fn log(&self) -> Vec<String> {
        let f: unsafe extern "C" fn() -> *const c_char = self.sym("api_fixture_log").unwrap();
        // SAFETY: returns a NUL-terminated static buffer.
        let s = unsafe { CStr::from_ptr(f()) }
            .to_string_lossy()
            .into_owned();
        s.lines().map(str::to_string).collect()
    }

    fn clear(&self) {
        let f: unsafe extern "C" fn() = self.sym("api_fixture_clear").unwrap();
        unsafe { f() }
    }

    fn done(&self) -> bool {
        let f: unsafe extern "C" fn() -> i32 = self.sym("api_fixture_done").unwrap();
        unsafe { f() != 0 }
    }
}

fn lib(minor: i32) -> &'static Lib {
    static V10: OnceLock<Lib> = OnceLock::new();
    static V12: OnceLock<Lib> = OnceLock::new();
    let cell = if minor == 0 { &V10 } else { &V12 };
    cell.get_or_init(|| Lib::open(build_fixture(minor)))
}

// ---------------------------------------------------------------- environment

const ME: u32 = 1;
const BOB: u32 = 2;
const CAROL: u32 = 3;

struct Env {
    lib: &'static Lib,
    plugin: Arc<LoadedPlugin>,
    cid: ConnId,
    conn: Arc<FakeConnection>,
    delegate: Arc<RecordingDelegate>,
    init_log: Vec<String>,
    _dyn: Arc<dyn HostConnection>,
    _g: MutexGuard<'static, ()>,
}

fn populate(c: &FakeConnection) {
    c.update(|s| {
        s.synchronized = true;
        s.local_session = Some(ME);
        s.server_version = Some((1, 5, 0));
        s.server_cert_sha1_hex = Some("abcdef0123".into());
        s.channels = vec![
            Arc::new(SnapChannel {
                id: 0,
                name: "Root".into(),
                ..Default::default()
            }),
            Arc::new(SnapChannel {
                id: 3,
                parent: Some(0),
                name: "Lobby".into(),
                description: BlobState::Known("<i>hi</i>".into()),
                ..Default::default()
            }),
            Arc::new(SnapChannel {
                id: 4,
                parent: Some(0),
                name: "Secret".into(),
                description: BlobState::Unsynchronized,
                ..Default::default()
            }),
        ];
        s.users = vec![
            Arc::new(SnapUser {
                session: ME,
                name: "Me".into(),
                channel_id: 0,
                cert_hash: "11aa".into(),
                ..Default::default()
            }),
            Arc::new(SnapUser {
                session: BOB,
                name: "Bob".into(),
                channel_id: 3,
                comment: BlobState::Known("bob's comment".into()),
                ..Default::default()
            }),
            Arc::new(SnapUser {
                session: CAROL,
                name: "carol".into(),
                channel_id: 3,
                comment: BlobState::Unsynchronized,
                ..Default::default()
            }),
        ];
    });
}

fn env(minor: i32) -> Env {
    let g = testing::fake_lock();
    let lib = lib(minor);
    lib.clear();
    let m = manager();
    let conn = FakeConnection::new();
    populate(&conn);
    let dyn_conn: Arc<dyn HostConnection> = conn.clone();
    let cid = m.connections.register(&dyn_conn, 1);
    m.set_focused_connection(Some(cid));
    let delegate = RecordingDelegate::new();
    m.set_delegate(Some(delegate.clone() as Arc<dyn PluginUiDelegate>));
    let plugin = m
        .activate(Activation {
            key: format!("api-probe-{minor}"),
            path: lib.path.clone(),
            symbols: lib.symbols(),
            library: None,
            granted_caps: 0,
            extension_allowed: false,
            positional_enabled: false,
            keyboard_enabled: false,
            audio_hooks_enabled: false,
            binding: BindingPolicy::BoundConnection,
            follow_focus: false,
        })
        .expect("activate api probe");
    let init_log = lib.log();
    lib.clear();
    delegate.take();
    Env {
        lib,
        plugin,
        cid,
        conn,
        delegate,
        init_log,
        _dyn: dyn_conn,
        _g: g,
    }
}

impl Env {
    /// Deliver `onUserAdded(conn, scenario)` on plugin-main and wait for it.
    fn run(&self, scenario: u32) {
        let rx = manager().post_and_flush(HostEvent::UserAdded {
            conn: self.cid,
            user: scenario,
        });
        rx.blocking_recv().expect("flush");
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let m = manager();
        let _ = m.deactivate(self.plugin.id);
        m.connections.retire(self.cid);
        m.mirror.forget_connection(self.cid);
        m.set_delegate(None);
        let d = HostMirror::default();
        m.mirror.set_transmission_mode(d.transmission_mode());
        m.mirror.set_self_mute(false);
        m.mirror.set_self_deaf(false);
        m.mirror.set_mic_activation_override(false);
        let (a, b, c, e) = d.positional_settings();
        m.mirror.set_positional_settings(a, b, c, e);
    }
}

// ---------------------------------------------------------------- tests

fn check_full_exercise(minor: i32) {
    let e = env(minor);
    let cid = e.cid.raw();
    assert_eq!(
        e.plugin.api,
        if minor == 0 {
            ApiTable::V1_0
        } else {
            ApiTable::V1_2
        }
    );
    // Inside mumble_init the plugin already sees its bound connection.
    assert_eq!(
        e.init_log,
        vec![
            format!("init active=0 conn={cid}"),
            "init local=0 user=1".into()
        ]
    );

    e.run(1);
    let expected: Vec<String> = [
        format!("getActiveServerConnection=0 {cid}"),
        "isConnectionSynchronized=0 1".into(),
        "getLocalUserID=0 1".into(),
        "getUserName=0 Bob".into(),
        "freeMemory=0".into(),
        "getUserName.missing=3".into(),
        "getChannelName=0 Lobby".into(),
        "getChannelName.missing=4".into(),
        "getAllUsers=0 1,2,3".into(),
        "getAllChannels=0 0,3,4".into(),
        "getChannelOfUser=0 3".into(),
        "getUsersInChannel=0 2".into(),
        "getLocalUserTransmissionMode=0 1".into(),
        "isUserLocallyMuted=0 0".into(),
        "isLocalUserMuted=0 0".into(),
        "isLocalUserDeafened=0 0".into(),
        "getUserHash=0 11aa".into(),
        "getServerHash=0 abcdef0123".into(),
        "getUserComment=0 bob's comment".into(),
        "getUserComment.blob=13".into(),
        "getChannelDescription=0 <i>hi</i>".into(),
        "requestLocalUserTransmissionMode=0".into(),
        "requestLocalUserTransmissionMode.bad=6".into(),
        "requestUserMove=0".into(),
        "requestMicrophoneActivationOvewrite=0".into(),
        "requestLocalMute=0".into(),
        "requestLocalMute.self=10".into(),
        "requestLocalUserMute=0".into(),
        "requestLocalUserDeaf=0".into(),
        "requestSetLocalUserComment=0".into(),
        "findUserByName=0 2".into(),
        "findUserByName.case=3".into(),
        "findChannelByName=0 3".into(),
        "findChannelByName.case=4".into(),
        "getMumbleSetting_bool=15".into(),
        "getMumbleSetting_int=0 50".into(),
        "getMumbleSetting_double=0 0.50".into(),
        "getMumbleSetting_string=15".into(),
        "getMumbleSetting_int.unknown=14".into(),
        "setMumbleSetting_bool=15".into(),
        "setMumbleSetting_int=15".into(),
        "setMumbleSetting_double=0".into(),
        "setMumbleSetting_string=15".into(),
        "sendData=0".into(),
        "sendData.big=17".into(),
        "sendData.id=18".into(),
        "sendData.receiver=3".into(),
        "log=0".into(),
        "playSample=0".into(),
        "badPlugin=9".into(),
        "badConnection=5".into(),
        "freeMemory.unknown=1".into(),
        "scenario1.done".into(),
    ]
    .into_iter()
    .collect();
    assert_eq!(e.lib.log(), expected);

    // Side effects on the connection: only valid requests, nothing for
    // rejected sendData calls.
    assert_eq!(
        e.conn.calls(),
        vec![
            FakeCall::RequestUserMove {
                session: BOB,
                channel: 0,
                password: Some("secret".into()),
            },
            FakeCall::SetComment("probe comment".into()),
            FakeCall::SendPluginData {
                receivers: vec![BOB, CAROL],
                data: b"hello".to_vec(),
                data_id: "probe.id".into(),
            },
        ]
    );

    // Write-backs through the delegate, in call order.
    let volume = if minor == 0 { "1" } else { "0.5" };
    let calls = e.delegate.take();
    let mut expected_calls = vec![
        "apply_setting:transmission_mode:2".to_string(),
        "apply_setting:mic_activation_override:true".into(),
        format!(r#"apply_setting:local_mute:{{"conn":{cid},"muted":true,"session":2}}"#),
        "apply_setting:self_mute:true".into(),
        "apply_setting:self_deaf:false".into(),
        format!(
            "apply_setting:mumble_setting:{}:0.25",
            SettingsKey::AUDIO_OUTPUT_PA_BLOOM
        ),
        format!("post_chat_line:{cid}:api-probe-{minor}:<b>API Probe:</b> hello &lt;world&gt;"),
        format!("play_sample:/tmp/probe.wav:{volume}"),
    ];
    // serde_json may order object keys either way; normalize local_mute.
    let normalize = |v: &mut Vec<String>| {
        for s in v.iter_mut() {
            if let Some(json) = s.strip_prefix("apply_setting:local_mute:") {
                let parsed: serde_json::Value = serde_json::from_str(json).unwrap();
                *s = format!("apply_setting:local_mute:{parsed}");
            }
        }
    };
    let mut calls = calls;
    normalize(&mut calls);
    normalize(&mut expected_calls);
    assert_eq!(calls, expected_calls);

    // Mirror reflects the requests right away.
    let m = manager();
    assert_eq!(m.mirror.transmission_mode(), TransmissionMode::PUSH_TO_TALK);
    assert!(m.mirror.mic_activation_override());
    assert!(m.mirror.is_locally_muted(e.cid, BOB));
    assert!(m.mirror.self_mute());
    assert!(!m.mirror.self_deaf());

    // The fixture freed everything it got.
    assert_eq!(m.curator.outstanding(e.plugin.id), 0);

    // After disable the old id is dead: 9.
    let id = e.plugin.id;
    let report = m.deactivate(id).unwrap();
    assert!(report.is_empty(), "{report:?}");
    let mut u = 0;
    let api = api_table_v1_2();
    // SAFETY: valid out pointer.
    assert_eq!(
        unsafe { (api.getLocalUserID)(id.raw(), cid, &mut u) },
        ErrorCode::INVALID_PLUGIN_ID
    );
}

#[test]
fn c_plugin_api_1_2_full_exercise_from_callback() {
    check_full_exercise(2);
}

#[test]
fn c_plugin_api_1_0_full_exercise_from_callback() {
    check_full_exercise(0);
}

fn check_foreign_thread_timeout(minor: i32) {
    let e = env(minor);
    let start = Instant::now();
    e.run(2);
    let elapsed = start.elapsed();
    let log = e.lib.log();
    assert_eq!(log.len(), 2, "{log:?}");
    let ms: u64 = log[0]
        .strip_prefix(&format!(
            "thread.blocked={} ms=",
            ErrorCode::API_REQUEST_TIMEOUT
        ))
        .unwrap_or_else(|| panic!("unexpected {log:?}"))
        .parse()
        .unwrap();
    assert!((750..3000).contains(&ms), "timeout took {ms} ms");
    assert_eq!(log[1], "scenario2.done");
    assert!(elapsed >= Duration::from_millis(750));
    // The cancelled request never ran, so nothing leaked.
    assert_eq!(manager().curator.outstanding(e.plugin.id), 0);
}

#[test]
fn c_plugin_foreign_thread_times_out_while_plugin_main_is_blocked() {
    check_foreign_thread_timeout(2);
}

#[test]
fn c_plugin_api_1_0_foreign_thread_timeout() {
    check_foreign_thread_timeout(0);
}

#[test]
fn c_plugin_foreign_thread_succeeds_when_plugin_main_is_free() {
    let e = env(2);
    e.run(3);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !e.lib.done() {
        assert!(Instant::now() < deadline, "foreign thread did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        e.lib.log(),
        vec![
            "scenario3.queued".to_string(),
            "thread.free=0 1".into(),
            "thread.getUserName=0 Bob".into(),
            "thread.freeMemory=0".into(),
            "thread.badPlugin=9".into(),
        ]
    );
    assert_eq!(manager().curator.outstanding(e.plugin.id), 0);
}

#[test]
fn c_plugin_unsynchronized_connection_is_11() {
    let e = env(2);
    // Unsynchronized bound connection: 11 everywhere except the sync query.
    e.conn.update(|s| s.synchronized = false);
    e.run(1);
    let log = e.lib.log();
    let get = |prefix: &str| {
        log.iter()
            .find(|l| l.starts_with(&format!("{prefix}=")))
            .unwrap_or_else(|| panic!("{prefix} in {log:?}"))
            .clone()
    };
    assert_eq!(
        get("isConnectionSynchronized"),
        "isConnectionSynchronized=0 0"
    );
    for f in [
        "getLocalUserID",
        "getUserName",
        "getAllUsers",
        "getAllChannels",
        "getUserHash",
        "getServerHash",
        "requestUserMove",
        "requestLocalMute",
        "requestSetLocalUserComment",
        "sendData",
        "sendData.big",
    ] {
        assert!(
            get(f).starts_with(&format!("{f}={}", ErrorCode::CONNECTION_UNSYNCHRONIZED)),
            "{f}: {}",
            get(f)
        );
    }
    // Global functions still work.
    assert_eq!(get("log"), "log=0");
    assert!(get("isLocalUserMuted").starts_with("isLocalUserMuted=0"));
    assert!(e.conn.calls().is_empty());
    assert_eq!(manager().curator.outstanding(e.plugin.id), 0);
}
