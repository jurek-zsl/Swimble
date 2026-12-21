//! Swimble extension core services (workstream E) through the real C ABI.
//!
//! `tests/fixtures/ext_core.c` is compiled with `cc` into a shared library,
//! opened with `dlopen`, and activated through the global plugin manager with
//! the extension handshake (`swimble_plugin_abi_version` +
//! `swimble_plugin_attach` before `mumble_init`). The fixture calls the
//! services from the test thread (not plugin-main) and logs every status and
//! every event it receives on plugin-main; the test compares those logs.

use mumble_core::plugin_host::binding::BindingPolicy;
use mumble_core::plugin_host::connections::{ConnId, HostConnection, SnapChannel, SnapUser};
use mumble_core::plugin_host::dispatcher::plugin_main;
use mumble_core::plugin_host::events::{HostEvent, UserField};
use mumble_core::plugin_host::ext::abi::*;
use mumble_core::plugin_host::ext::services;
use mumble_core::plugin_host::loader::PluginSymbols;
use mumble_core::plugin_host::testing::{self, FakeCall, FakeConnection, RecordingDelegate};
use mumble_core::plugin_host::{manager, Activation};
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

fn build_fixture() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join(format!("swimble-ext-core-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("fixture dir");
    let ext = if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    let out = dir.join(format!("libext_core.{ext}"));
    let mut cmd = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()));
    cmd.args([
        "-std=c11",
        "-D_POSIX_C_SOURCE=200809L",
        "-Wall",
        "-Wextra",
        "-fPIC",
    ]);
    if cfg!(target_os = "macos") {
        cmd.arg("-dynamiclib");
    } else {
        cmd.arg("-shared");
    }
    let output = cmd
        .arg("-I")
        .arg(root.join("native"))
        .arg("-I")
        .arg(root.join("include"))
        .arg(root.join("tests/fixtures/ext_core.c"))
        .arg("-o")
        .arg(&out)
        .arg("-lpthread")
        .output()
        .expect("run cc");
    assert!(
        output.status.success(),
        "compiling ext_core.c failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    out
}

struct Lib {
    handle: usize,
    path: PathBuf,
}

impl Lib {
    fn open(path: PathBuf) -> Lib {
        let c = CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: plain dlopen of a library we just built; never closed.
        let handle = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        assert!(!handle.is_null(), "dlopen {}", path.display());
        Lib {
            handle: handle as usize,
            path,
        }
    }

    fn sym<F: Copy>(&self, name: &str) -> Option<F> {
        assert_eq!(std::mem::size_of::<F>(), std::mem::size_of::<*mut c_void>());
        let c = CString::new(name).unwrap();
        // SAFETY: dlsym on a live handle; F matches the export's signature.
        unsafe {
            let p = libc::dlsym(self.handle as *mut c_void, c.as_ptr());
            (!p.is_null()).then(|| std::mem::transmute_copy::<*mut c_void, F>(&p))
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
            swimble_abi_version: self.sym("swimble_plugin_abi_version"),
            swimble_attach: self.sym("swimble_plugin_attach"),
            ..Default::default()
        }
    }

    fn call(&self, name: &str) {
        let f: unsafe extern "C" fn() = self.sym(name).expect(name);
        unsafe { f() }
    }

    fn int(&self, name: &str) -> i32 {
        let f: unsafe extern "C" fn() -> i32 = self.sym(name).expect(name);
        unsafe { f() }
    }

    /// Take the fixture log.
    fn log(&self) -> Vec<String> {
        let f: unsafe extern "C" fn() -> *const c_char = self.sym("ext_log").unwrap();
        // SAFETY: NUL-terminated static buffer.
        let s = unsafe { CStr::from_ptr(f()) }
            .to_string_lossy()
            .into_owned();
        self.call("ext_clear");
        s.lines().map(str::to_string).collect()
    }
}

fn flush() {
    plugin_main().call_api(|| ()).unwrap();
}

fn line<'a>(log: &'a [String], prefix: &str) -> &'a str {
    log.iter()
        .find(|l| l.starts_with(prefix))
        .unwrap_or_else(|| panic!("no line starting with {prefix:?} in {log:#?}"))
}

fn events(log: &[String], kind: u32) -> Vec<String> {
    let p = format!("ev {kind} ");
    log.iter().filter(|l| l.starts_with(&p)).cloned().collect()
}

#[test]
fn extension_core_services_through_c_abi() {
    let _g = testing::fake_lock();
    let data_root = tempfile::tempdir().unwrap();
    services::core::set_data_root(Some(data_root.path().to_path_buf()));
    let lib = Lib::open(build_fixture());
    let m = manager();
    let delegate = RecordingDelegate::new();
    m.set_delegate(Some(delegate.clone()));

    let conn = FakeConnection::new();
    conn.update(|s| {
        s.synchronized = true;
        s.title = "Fixture Server".into();
        s.host = "localhost".into();
        s.port = 64738;
        s.local_session = Some(1);
        s.server_version = Some((1, 5, 0));
        s.users = vec![
            Arc::new(SnapUser {
                session: 1,
                name: "me".into(),
                ..Default::default()
            }),
            Arc::new(SnapUser {
                session: 2,
                name: "bob".into(),
                channel_id: 0,
                ..Default::default()
            }),
        ];
        s.channels = vec![Arc::new(SnapChannel {
            id: 0,
            name: "Root".into(),
            ..Default::default()
        })];
    });
    let conn_dyn: Arc<dyn HostConnection> = conn.clone();
    let cid = m.connections.register(&conn_dyn, 1);
    services::net::forget(cid);

    let key = "ext-core-fixture";
    let granted = SWIMBLE_CAP_STORAGE | SWIMBLE_CAP_NET_PLUGIN_DATA | SWIMBLE_CAP_OPEN_URL;
    let plugin = m
        .activate(Activation {
            key: key.into(),
            path: lib.path.clone(),
            symbols: lib.symbols(),
            library: None,
            granted_caps: granted,
            extension_allowed: true,
            positional_enabled: false,
            keyboard_enabled: false,
            audio_hooks_enabled: false,
            binding: BindingPolicy::BoundConnection,
            follow_focus: false,
        })
        .expect("activate");
    if plugin.binding().bound() != Some(cid) {
        m.bind_to_connection(key, cid).unwrap();
        flush();
    }
    assert_eq!(lib.int("ext_attached"), 1);
    assert!(plugin.attachment().is_some());
    let log = lib.log();
    assert!(log.contains(&"init attached=1".to_string()), "{log:?}");

    // -- core / storage / settings / permissions / connections ---------------
    lib.call("ext_keep_core");
    lib.call("ext_selftest");
    flush();
    let log = lib.log();
    for svc in [
        SWIMBLE_SERVICE_CORE,
        SWIMBLE_SERVICE_STORAGE,
        SWIMBLE_SERVICE_SETTINGS,
        SWIMBLE_SERVICE_PERMISSIONS,
        SWIMBLE_SERVICE_CONNECTIONS,
    ] {
        assert!(log.contains(&format!("svc {svc} 0 1")), "{svc}: {log:#?}");
    }
    let info = line(&log, "core.get_info 0 ");
    let info: serde_json::Value =
        serde_json::from_str(info.trim_start_matches("core.get_info 0 ")).unwrap();
    assert_eq!(info["plugin_key"], key);
    assert_eq!(info["plugin_id"], plugin.id.raw());
    assert_eq!(
        PathBuf::from(info["bundle_dir"].as_str().unwrap()),
        lib.path.parent().unwrap()
    );
    let data_dir = PathBuf::from(info["data_dir"].as_str().unwrap());
    assert!(data_dir.starts_with(data_root.path()) && data_dir.is_dir());
    assert!(log.contains(&"core.open_url 0".to_string()), "{log:#?}");
    assert!(log.contains(&format!("core.open_url.file {SWIMBLE_INVALID_ARG}")));
    assert!(delegate
        .take()
        .contains(&"open_url:https://example.com/x".to_string()));

    assert!(log.contains(&"kv.set 0".to_string()));
    assert!(log.contains(&"kv.get 0 hello".to_string()), "{log:#?}");
    assert!(
        log.contains(&format!("kv.get.missing {SWIMBLE_NOT_FOUND}")),
        "{log:#?}"
    );
    assert!(log.contains(&r#"kv.list 0 ["greeting"]"#.to_string()));
    assert!(log.contains(&"kv.delete 0".to_string()));

    assert!(log.contains(&"settings.register 0".to_string()));
    assert!(log.contains(&"settings.get 0 50".to_string()), "{log:#?}");
    assert!(log.contains(&format!("settings.set.range {SWIMBLE_INVALID_ARG}")));
    assert!(log.contains(&"settings.set 0".to_string()));
    assert!(log.contains(&format!("settings.get_secret {SWIMBLE_DENIED}")));
    let settings =
        std::fs::read_to_string(data_dir.join("settings.json")).expect("settings persisted");
    assert!(settings.contains("\"volume\":80"), "{settings}");

    assert!(log.contains(&format!("perm.query 0 {granted}")), "{log:#?}");
    let req: u64 = line(&log, "perm.request 0 ")
        .rsplit(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let perm_events = events(&log, SWIMBLE_EV_PERMISSION);
    assert_eq!(
        perm_events,
        vec![format!(
            "ev {SWIMBLE_EV_PERMISSION} -1 {req} {SWIMBLE_CAP_STORAGE} {{\"denied\":[],\"granted\":[\"storage\"]}}"
        )]
    );

    assert!(
        log.contains(&format!("conn.bound 0 {}", cid.raw())),
        "{log:#?}"
    );
    let list = line(&log, "conn.list 0 ").trim_start_matches("conn.list 0 ");
    let list: serde_json::Value = serde_json::from_str(list).unwrap();
    assert!(list
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["id"] == cid.raw() && c["title"] == "Fixture Server" && c["bound"] == true));
    assert!(log.contains(&"conn.title 0 Fixture Server".to_string()));
    assert!(line(&log, "conn.user 0 ").contains("\"name\":\"bob\""));

    // -- net ----------------------------------------------------------------
    let net: unsafe extern "C" fn(u32) = lib.sym("ext_net").unwrap();
    unsafe { net(2) };
    let log = lib.log();
    assert!(log.contains(&"net.budget 0 4 15".to_string()), "{log:#?}");
    assert!(log.contains(&"net.send 0".to_string()));
    assert!(log.contains(&format!("net.send.big {SWIMBLE_TOO_LARGE}")));
    assert!(log.contains(&format!("net.send.nobody {SWIMBLE_NOT_FOUND}")));
    assert!(log.contains(&"net.flood limited=1".to_string()), "{log:#?}");
    let sent = conn
        .calls()
        .into_iter()
        .filter(|c| matches!(c, FakeCall::SendPluginData { .. }))
        .count();
    // 1 ping + 14 flood messages fit the burst of 15.
    assert_eq!(sent, 15);
    assert_eq!(
        conn.calls()[0],
        FakeCall::SendPluginData {
            receivers: vec![2],
            data: b"ping".to_vec(),
            data_id: "ext.ping".into()
        }
    );

    // -- timers ---------------------------------------------------------------
    let timers: unsafe extern "C" fn(*mut u64, *mut u64) = lib.sym("ext_timers").unwrap();
    let (mut one, mut rep) = (0u64, 0u64);
    unsafe { timers(&mut one, &mut rep) };
    std::thread::sleep(Duration::from_millis(150));
    flush();
    let cancel: unsafe extern "C" fn(u64) -> i32 = lib.sym("ext_timer_cancel").unwrap();
    assert_eq!(unsafe { cancel(rep) }, SWIMBLE_OK);
    flush();
    let log = lib.log();
    assert!(log.contains(&format!("timer.start.bad {SWIMBLE_INVALID_ARG}")));
    assert!(log.contains(&"timer.cancel 0".to_string()));
    let gone: u64 = line(&log, "timer.cancelled ")
        .rsplit(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let timer_ev = events(&log, SWIMBLE_EV_TIMER);
    let of = |id: u64| -> Vec<String> {
        timer_ev
            .iter()
            .filter(|l| l.starts_with(&format!("ev {SWIMBLE_EV_TIMER} -1 {id} ")))
            .cloned()
            .collect()
    };
    assert_eq!(
        of(one),
        vec![format!("ev {SWIMBLE_EV_TIMER} -1 {one} 1 {{}}")]
    );
    assert!(of(rep).len() >= 2, "{log:#?}");
    assert!(of(gone).is_empty());
    std::thread::sleep(Duration::from_millis(50));
    flush();
    assert!(events(&lib.log(), SWIMBLE_EV_TIMER).is_empty());
    assert_eq!(unsafe { cancel(one) }, SWIMBLE_NOT_FOUND);

    // -- to_swimble_event through dispatch ------------------------------------
    m.events.post(HostEvent::AppState { foreground: true });
    m.events.post(HostEvent::TransmissionChanged {
        conn: cid,
        talking: true,
        mode: 1,
    });
    m.events.post(HostEvent::UserStateChanged {
        conn: cid,
        user: 2,
        fields: vec![UserField::SelfMute],
    });
    // Another connection's state stays invisible to a bound plugin.
    m.events.post(HostEvent::UserStateChanged {
        conn: ConnId(cid.raw() + 100_000),
        user: 2,
        fields: vec![UserField::SelfMute],
    });
    let text = HostEvent::TextMessage {
        conn: cid,
        actor: Some(2),
        channels: vec![0],
        trees: vec![],
        users: vec![],
        html: Arc::from("hello <b>all</b>"),
        outgoing: false,
    };
    // Without CAP_CHAT_READ the message is not delivered.
    m.events.post(text.clone());
    m.post_and_flush(HostEvent::AppState { foreground: false })
        .blocking_recv()
        .unwrap();
    let log = lib.log();
    assert_eq!(
        events(&log, SWIMBLE_EV_APP_STATE),
        vec![
            format!("ev {SWIMBLE_EV_APP_STATE} -1 0 1 {{\"foreground\":true}}"),
            format!("ev {SWIMBLE_EV_APP_STATE} -1 0 0 {{\"foreground\":false}}"),
        ]
    );
    assert_eq!(
        events(&log, SWIMBLE_EV_TRANSMISSION),
        vec![format!(
            "ev {SWIMBLE_EV_TRANSMISSION} {} 0 1 {{\"mode\":\"voice_activation\",\"talking\":true}}",
            cid.raw()
        )]
    );
    let us = events(&log, SWIMBLE_EV_USER_STATE);
    assert_eq!(us.len(), 1, "{log:#?}");
    assert!(us[0].starts_with(&format!("ev {SWIMBLE_EV_USER_STATE} {} 2 0 ", cid.raw())));
    assert!(us[0].contains("\"changed\":[\"self_mute\"]") && us[0].contains("\"name\":\"bob\""));
    assert!(events(&log, SWIMBLE_EV_TEXT_MESSAGE).is_empty());
    assert!(!log.iter().any(|l| l.contains("NOT-NUL-TERMINATED")));

    m.set_grants(key, granted | SWIMBLE_CAP_CHAT_READ).unwrap();
    m.post_and_flush(text).blocking_recv().unwrap();
    let log = lib.log();
    assert_eq!(
        events(&log, SWIMBLE_EV_TEXT_MESSAGE),
        vec![format!(
            "ev {SWIMBLE_EV_TEXT_MESSAGE} {} 0 {SWIMBLE_TEXTF_INCOMING} {{\"actor\":2,\"channels\":[0],\"html\":\"hello <b>all</b>\",\"trees\":[],\"users\":[]}}",
            cid.raw()
        )]
    );

    // -- settings changed by the user ------------------------------------------
    services::settings::settings_changed(key, vec!["volume".into()]).unwrap();
    flush();
    assert_eq!(
        events(&lib.log(), SWIMBLE_EV_SETTINGS_CHANGED),
        vec![format!(
            "ev {SWIMBLE_EV_SETTINGS_CHANGED} -1 0 0 {{\"keys\":[\"volume\"]}}"
        )]
    );

    // -- detach ---------------------------------------------------------------
    m.deactivate(plugin.id).unwrap();
    assert_eq!(lib.int("ext_detached"), 1);
    lib.call("ext_after_detach");
    lib.call("ext_kept_core_call");
    let log = lib.log();
    assert!(
        log.contains(&format!("after.get_service {SWIMBLE_DETACHED}")),
        "{log:#?}"
    );
    assert!(log.contains(&"after.release ok".to_string()));
    assert!(
        log.contains(&format!("after.core.get_info {SWIMBLE_DETACHED}")),
        "{log:#?}"
    );

    m.connections.retire(cid);
    services::net::forget(cid);
    m.set_delegate(None);
    services::core::set_data_root(None);
    testing::fake_log_take();
}
