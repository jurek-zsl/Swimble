//! Swimble extension UI & chat services (workstream F) through the real C ABI.
//!
//! `tests/fixtures/extui_plugin.c` is compiled with `cc` into a shared
//! library, opened with `dlopen`, and activated through the global plugin
//! manager with the extension handshake. The fixture calls ui, prompts,
//! notify, overlay, shortcuts, chat and server_actions from the test thread
//! (not plugin-main) and answers chat filters, commands, UI clicks and
//! shortcuts re-entrantly from `on_host_event`; the test checks the fixture
//! log, the Swift delegate calls and the fake connection.

use mumble_core::plugin_host::binding::BindingPolicy;
use mumble_core::plugin_host::connections::{
    ConnId, HostConnection, ServerAction, SnapChannel, SnapUser, TextTarget,
};
use mumble_core::plugin_host::dispatcher::plugin_main;
use mumble_core::plugin_host::events::HostEvent;
use mumble_core::plugin_host::ext::abi::*;
use mumble_core::plugin_host::ext::services::chat::{self, FilterOutcome};
use mumble_core::plugin_host::ext::services::{prompts, shortcuts, ui};
use mumble_core::plugin_host::loader::PluginSymbols;
use mumble_core::plugin_host::testing::{self, FakeCall, FakeConnection, RecordingDelegate};
use mumble_core::plugin_host::{manager, Activation};
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn build_fixture() -> PathBuf {
    build_fixture_named("extui_plugin")
}

/// Each test builds its own copy (separate file, separate dlopen handle and
/// fixture globals), so tests never overwrite a loaded library.
fn build_fixture_named(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join(format!("swimble-extui-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("fixture dir");
    let ext = if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    let out = dir.join(format!("lib{name}.{ext}"));
    let mut cmd = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()));
    cmd.args([
        "-std=c11",
        "-D_POSIX_C_SOURCE=200809L",
        "-Wall",
        "-Wextra",
        "-Werror",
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
        .arg(root.join("tests/fixtures/extui_plugin.c"))
        .arg("-o")
        .arg(&out)
        .arg("-lpthread")
        .output()
        .expect("run cc");
    assert!(
        output.status.success(),
        "compiling extui_plugin.c failed:\n{}",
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

    fn call_i(&self, name: &str, v: i32) {
        let f: unsafe extern "C" fn(i32) = self.sym(name).expect(name);
        unsafe { f(v) }
    }

    fn log(&self) -> Vec<String> {
        let f: unsafe extern "C" fn() -> *const c_char = self.sym("extui_log").unwrap();
        // SAFETY: NUL-terminated static buffer.
        let s = unsafe { CStr::from_ptr(f()) }
            .to_string_lossy()
            .into_owned();
        self.call("extui_clear");
        s.lines().map(str::to_string).collect()
    }
}

fn flush() {
    plugin_main().call_api(|| ()).unwrap();
}

fn has(log: &[String], l: &str) -> bool {
    log.iter().any(|x| x == l)
}

fn line<'a>(log: &'a [String], prefix: &str) -> &'a str {
    log.iter()
        .find(|l| l.starts_with(prefix))
        .unwrap_or_else(|| panic!("no line starting with {prefix:?} in {log:#?}"))
}

fn last_u64(l: &str) -> u64 {
    l.rsplit(' ').next().unwrap().parse().unwrap()
}

fn events(log: &[String], kind: u32) -> Vec<String> {
    let p = format!("ev {kind} ");
    log.iter().filter(|l| l.starts_with(&p)).cloned().collect()
}

#[test]
fn extension_ui_and_chat_services_through_c_abi() {
    let _g = testing::fake_lock();
    let lib = Lib::open(build_fixture());
    let m = manager();
    let delegate = RecordingDelegate::new();
    m.set_delegate(Some(delegate.clone()));

    let conn = FakeConnection::new();
    conn.update(|s| {
        s.synchronized = true;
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
    let key = "extui-fixture";
    let granted = SWIMBLE_CAP_UI
        | SWIMBLE_CAP_PROMPTS
        | SWIMBLE_CAP_NOTIFY
        | SWIMBLE_CAP_OVERLAY
        | SWIMBLE_CAP_SHORTCUTS
        | SWIMBLE_CAP_CHAT_READ
        | SWIMBLE_CAP_CHAT_WRITE
        | SWIMBLE_CAP_CHAT_FILTER
        | SWIMBLE_CAP_SERVER_ACTIONS;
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
    let log = lib.log();
    assert!(has(&log, "init attached=1"), "{log:#?}");
    for (svc, version) in [
        (SWIMBLE_SERVICE_UI, SWIMBLE_SERVICE_UI_VERSION),
        (SWIMBLE_SERVICE_PROMPTS, 1),
        (SWIMBLE_SERVICE_NOTIFY, 1),
        (SWIMBLE_SERVICE_OVERLAY, 1),
        (SWIMBLE_SERVICE_SHORTCUTS, 1),
        (SWIMBLE_SERVICE_CHAT, 1),
        (SWIMBLE_SERVICE_SERVER_ACTIONS, 1),
    ] {
        // The host reports the version it offers (>= the 1 the plugin asks for).
        assert!(
            has(&log, &format!("svc {svc} 0 {version}")),
            "{svc}: {log:#?}"
        );
    }
    flush();
    delegate.take();

    // -- every service from a foreign thread ------------------------------
    shortcuts::set_bindings(key, r#"{"airhorn":"⌥F5"}"#).unwrap();
    lib.call_i("extui_run", cid.raw());
    flush();
    let log = lib.log();
    for ok in [
        "ui.set.settings 0",
        "ui.set.hud 0",
        "ui.set.window 0",
        "ui.open 0",
        "ui.close 0",
        "ui.set.user_menu 0",
        "notify.post 0",
        "notify.withdraw 0",
        "overlay.set 0",
        "shortcuts.declare 0",
        "chat.register 0",
        "chat.filter.in 0",
        "chat.filter.out 0",
        "chat.send 0",
        "chat.send.private 0",
        "chat.card 0",
    ] {
        assert!(has(&log, ok), "{ok}: {log:#?}");
    }
    for (what, code) in [
        ("ui.set.hud.invisible", SWIMBLE_NOT_FOUND),
        ("ui.set.badslot", SWIMBLE_INVALID_ARG),
        ("ui.set.badtree", SWIMBLE_INVALID_ARG),
        ("ui.open.missing", SWIMBLE_NOT_FOUND),
        ("prompt.show.second", SWIMBLE_RATE_LIMITED),
        ("notify.post.bad", SWIMBLE_INVALID_ARG),
        ("overlay.set.bad", SWIMBLE_INVALID_ARG),
        ("chat.register.bad", SWIMBLE_INVALID_ARG),
        ("chat.send.nochan", SWIMBLE_NOT_FOUND),
        ("chat.resolve.unknown", SWIMBLE_NOT_FOUND),
        ("action.bad", SWIMBLE_INVALID_ARG),
    ] {
        assert!(has(&log, &format!("{what} {code}")), "{what}: {log:#?}");
    }
    assert!(
        has(&log, &format!("action.mute.nouser {SWIMBLE_NOT_FOUND} 0")),
        "{log:#?}"
    );
    assert!(
        has(
            &log,
            r#"shortcuts.bindings 0 {"airhorn":"⌥F5","talk":null}"#
        ),
        "{log:#?}"
    );
    let prompt_req = last_u64(line(&log, "prompt.show 0 "));
    let move_req = last_u64(line(&log, "action.move 0 "));
    let query_req = last_u64(line(&log, "action.query 0 "));
    assert!(prompt_req > 0 && move_req > 0 && query_req > move_req);

    // Swift saw everything, in call order.
    let calls = delegate.take();
    let c = cid.raw();
    let expect_prefixes = [
        "ui_tree_changed:extui-fixture:settings:{".to_string(),
        format!("ui_tree_changed:extui-fixture:hud:{c}:{{"),
        "ui_tree_changed:extui-fixture:window:main:{".into(),
        r#"open_window:extui-fixture:main:{"height":200,"title":"Main","width":320}"#.into(),
        "close_window:extui-fixture:main".into(),
        "ui_tree_changed:extui-fixture:user_menu:{".into(),
        format!("show_prompt:extui-fixture:{prompt_req}:{{"),
        r#"post_notification:extui-fixture:{"body":"World","id":"n1","sound":true,"title":"Hello"}"#
            .into(),
        r#"post_notification:extui-fixture:{"id":"n1","withdraw":true}"#.into(),
        "ui_tree_changed:extui-fixture:overlay:{".into(),
        r#"shortcuts_changed:extui-fixture:[{"hold":false,"id":"airhorn","label":"Airhorn"},{"hold":true,"id":"talk","label":"Talk"}]"#.into(),
        "chat_commands_changed".into(),
        format!("post_chat_card:{c}:extui-fixture:{{"),
        format!("plugin_action_attributed:extui-fixture:{c}:moved bob to Root"),
        format!("plugin_action_attributed:extui-fixture:{c}:queried registered users"),
    ];
    assert_eq!(calls.len(), expect_prefixes.len(), "{calls:#?}");
    for (call, p) in calls.iter().zip(&expect_prefixes) {
        assert!(call.starts_with(p.as_str()), "{call} !~ {p}");
    }
    assert!(calls[9].contains(r#""placement":"bottom""#));
    assert_eq!(
        conn.calls(),
        vec![
            FakeCall::SendTextMessage {
                target: TextTarget {
                    channels: vec![0],
                    ..Default::default()
                },
                html: "hello from plugin".into(),
            },
            FakeCall::SendTextMessage {
                target: TextTarget {
                    users: vec![2],
                    ..Default::default()
                },
                html: "psst".into(),
            },
            FakeCall::ServerAction {
                plugin: plugin.id,
                request: move_req,
                action: ServerAction::Move {
                    session: 2,
                    channel: 0
                },
            },
            FakeCall::ServerAction {
                plugin: plugin.id,
                request: query_req,
                action: ServerAction::QueryUsers {
                    ids: vec![],
                    names: vec!["bob".into()]
                },
            },
        ]
    );
    let snap = ui::snapshot(key);
    let slots: Vec<&str> = snap.iter().map(|(s, _)| s.as_str()).collect();
    let hud = format!("hud:{c}");
    assert_eq!(
        slots,
        vec![
            hud.as_str(),
            "overlay",
            "settings",
            "user_menu",
            "window:main"
        ]
    );
    assert_eq!(chat::commands().len(), 1);
    assert_eq!(chat::commands()[0].completions, vec!["d6", "d20"]);

    // -- answers from Swift -----------------------------------------------
    prompts::prompt_result(key, prompt_req, r#"{"button":"yes","fields":{}}"#).unwrap();
    flush();
    let log = lib.log();
    assert_eq!(
        events(&log, SWIMBLE_EV_PROMPT_RESULT),
        vec![format!(
            r#"ev {SWIMBLE_EV_PROMPT_RESULT} -1 {prompt_req} 0 {{"button":"yes","fields":{{}}}}"#
        )]
    );

    // UI click → the plugin patches its settings tree from plugin-main.
    ui::ui_event(key, r#"{"slot":"settings","node":"go","action":"click"}"#).unwrap();
    flush();
    flush();
    let log = lib.log();
    assert_eq!(events(&log, SWIMBLE_EV_UI).len(), 1, "{log:#?}");
    assert!(has(&log, "ui.click.patch 0"), "{log:#?}");
    let calls = delegate.take();
    assert_eq!(calls.len(), 1, "{calls:#?}");
    assert!(calls[0].starts_with("ui_tree_changed:extui-fixture:settings:"));
    assert!(calls[0].contains(r#""label":"Clicked""#));
    // A user-menu click carries its context connection.
    ui::ui_event(
        key,
        &format!(r#"{{"slot":"user_menu","node":"poke","action":"select","context":{{"conn":{c},"session":2}}}}"#),
    )
    .unwrap();
    flush();
    let log = lib.log();
    let ev = events(&log, SWIMBLE_EV_UI);
    assert_eq!(ev.len(), 1);
    assert!(
        ev[0].starts_with(&format!("ev {SWIMBLE_EV_UI} {c} 0 0 ")),
        "{ev:?}"
    );

    // Shortcut press → the plugin posts a notification.
    mumble_core::plugin_host::ext::services::shortcuts::shortcut_pressed(key, "airhorn", true)
        .unwrap();
    flush();
    flush();
    let log = lib.log();
    assert!(has(
        &log,
        &format!(r#"ev {SWIMBLE_EV_SHORTCUT} -1 0 1 {{"action":"airhorn"}}"#)
    ));
    assert!(has(&log, "shortcut.notify 0"), "{log:#?}");
    assert!(delegate.take().iter().any(|c| c.contains(r#""id":"sc""#)));

    // Slash command → the plugin replies into the current channel.
    assert!(chat::run_command(cid, 0, "/roll d6"));
    assert!(!chat::run_command(cid, 0, "/unknown"));
    flush();
    let log = lib.log();
    assert!(has(
        &log,
        &format!(
            r#"ev {SWIMBLE_EV_CHAT_COMMAND} {c} 0 0 {{"args":"d6","channel":0,"name":"roll"}}"#
        )
    ));
    assert!(has(&log, "command.reply 0"), "{log:#?}");
    assert_eq!(
        conn.calls().last(),
        Some(&FakeCall::SendTextMessage {
            target: TextTarget {
                channels: vec![0],
                ..Default::default()
            },
            html: "rolled 4".into(),
        })
    );

    // -- filters (answered inline on plugin-main) --------------------------
    let rx = chat::filter_incoming(cid, Some(2), "hello");
    assert_eq!(
        rx.blocking_recv().unwrap(),
        FilterOutcome::Replace("<i>hello</i>".into())
    );
    let rx = chat::filter_incoming(cid, Some(2), "a badword here");
    assert_eq!(rx.blocking_recv().unwrap(), FilterOutcome::Drop);
    let rx = chat::filter_outgoing(cid, "hey");
    assert_eq!(
        rx.blocking_recv().unwrap(),
        FilterOutcome::Replace("<i>hey</i>".into())
    );
    let t0 = Instant::now();
    let rx = chat::filter_incoming(cid, Some(2), "slow one");
    assert_eq!(rx.blocking_recv().unwrap(), FilterOutcome::Pass);
    assert!(t0.elapsed() >= Duration::from_millis(45));
    // Another connection is invisible to the bound plugin.
    let rx = chat::filter_incoming(ConnId(cid.raw() + 1000), Some(2), "hello");
    assert_eq!(rx.blocking_recv().unwrap(), FilterOutcome::Pass);
    flush();
    let log = lib.log();
    let filter_events = events(&log, SWIMBLE_EV_TEXT_MESSAGE);
    assert_eq!(filter_events.len(), 4, "{log:#?}");
    let inflags = SWIMBLE_TEXTF_INCOMING | SWIMBLE_TEXTF_FILTER;
    let outflags = SWIMBLE_TEXTF_OUTGOING | SWIMBLE_TEXTF_FILTER;
    assert!(filter_events[0].contains(&format!(" {inflags} ")));
    assert!(filter_events[0].ends_with(r#""html":"hello","trees":[],"users":[]}"#));
    assert!(filter_events[2].contains(&format!(" {outflags} ")));
    assert!(filter_events[2].contains(r#""actor":1"#));
    assert_eq!(
        log.iter().filter(|l| *l == "filter.resolve 0").count(),
        4,
        "{log:#?}"
    );

    // -- server action result routed back ----------------------------------
    m.events.post(HostEvent::ServerActionResult {
        conn: cid,
        plugin: plugin.id,
        request: query_req,
        status: SWIMBLE_OK,
        json: Arc::from(r#"{"users":[{"id":3,"name":"bob"}]}"#),
    });
    flush();
    flush();
    let log = lib.log();
    assert_eq!(
        events(&log, SWIMBLE_EV_SERVER_ACTION_RESULT),
        vec![format!(
            r#"ev {SWIMBLE_EV_SERVER_ACTION_RESULT} {c} {query_req} 0 {{"users":[{{"id":3,"name":"bob"}}]}}"#
        )]
    );

    // -- overlay clear, then disable: everything is withdrawn from Swift ----
    lib.call("extui_clear_overlay");
    flush();
    assert!(has(&lib.log(), "overlay.clear 0"));
    assert_eq!(
        delegate.take(),
        vec!["ui_tree_changed:extui-fixture:overlay:".to_string()]
    );
    m.deactivate(plugin.id).expect("deactivate");
    flush();
    let calls = delegate.take();
    for slot in ["settings", hud.as_str(), "user_menu", "window:main"] {
        assert!(
            calls.contains(&format!("ui_tree_changed:extui-fixture:{slot}:")),
            "{slot}: {calls:#?}"
        );
    }
    assert!(calls.contains(&"shortcuts_changed:extui-fixture:[]".to_string()));
    assert!(calls.contains(&"chat_commands_changed".to_string()));
    assert!(ui::snapshot(key).is_empty());
    assert!(chat::commands().is_empty());
    let mut rx = chat::filter_incoming(cid, Some(2), "hello");
    assert_eq!(rx.try_recv().unwrap(), FilterOutcome::Pass);
    assert!(!chat::run_command(cid, 0, "/roll"));
    lib.call("extui_after_detach");
    let log = lib.log();
    assert!(
        has(&log, &format!("after.ui {SWIMBLE_DETACHED}")),
        "{log:#?}"
    );
    assert!(
        has(&log, &format!("after.action {SWIMBLE_DETACHED}")),
        "{log:#?}"
    );

    m.connections.retire(cid);
    flush();
    m.set_delegate(None);
}

/// State a plugin published from inside a failing `mumble_init` is withdrawn
/// from Swift, and a later instance of the same plugin is not blocked by it.
#[test]
fn failed_init_withdraws_published_state() {
    let _g = testing::fake_lock();
    let lib = Lib::open(build_fixture_named("extui_initfail"));
    let m = manager();
    let prev = m.delegate();
    let delegate = RecordingDelegate::new();
    m.set_delegate(Some(delegate.clone()));
    flush();
    delegate.take();
    let key = "extui-initfail";
    let granted =
        SWIMBLE_CAP_UI | SWIMBLE_CAP_PROMPTS | SWIMBLE_CAP_SHORTCUTS | SWIMBLE_CAP_CHAT_FILTER;
    let activation = || Activation {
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
    };
    lib.call_i("extui_set_init_mode", 1);
    assert!(m.activate(activation()).is_err());
    flush();
    let log = lib.log();
    let publish = line(&log, "init.publish ");
    assert!(publish.starts_with("init.publish 0 0 0 0 "), "{log:#?}");
    let req = last_u64(publish);
    assert!(has(&log, "detach"), "{log:#?}");
    let calls = delegate.take();
    let pos = |c: &str| calls.iter().position(|x| x == c);
    let set = calls
        .iter()
        .position(|x| x.starts_with(&format!("ui_tree_changed:{key}:settings:{{")))
        .expect("tree forwarded");
    let cleared = pos(&format!("ui_tree_changed:{key}:settings:")).expect("tree withdrawn");
    assert!(set < cleared, "{calls:#?}");
    let declared = calls
        .iter()
        .position(|x| x.starts_with(&format!("shortcuts_changed:{key}:[{{")))
        .expect("shortcuts forwarded");
    let undeclared = pos(&format!("shortcuts_changed:{key}:[]")).expect("shortcuts withdrawn");
    assert!(declared < undeclared, "{calls:#?}");
    let shown = calls
        .iter()
        .position(|x| x.starts_with(&format!("show_prompt:{key}:{req}:")))
        .expect("prompt shown");
    let cancelled = pos(&format!("cancel_prompt:{key}:{req}")).expect("prompt withdrawn");
    assert!(shown < cancelled, "{calls:#?}");
    assert!(ui::snapshot(key).is_empty());
    assert!(shortcuts::declared(key).is_empty());
    assert!(chat::commands().iter().all(|c| c.plugin_key != key));
    assert!(matches!(
        prompts::prompt_result(key, req, r#"{"cancelled":true}"#),
        Err(mumble_core::plugin_host::HostError::NotFound(_))
    ));

    // A healthy re-enable can show a prompt at once (no ghost sheet).
    lib.call_i("extui_set_init_mode", 0);
    let plugin = m.activate(activation()).expect("activate");
    let log = lib.log();
    assert!(has(&log, "init attached=1"), "{log:#?}");
    let inst = plugin.attachment().unwrap().instance;
    let show = prompts::vtable().unwrap().show.unwrap();
    let mut r = 0u64;
    let p = r#"{"title":"Again","buttons":[{"id":"ok","label":"OK"}]}"#;
    assert_eq!(
        unsafe { show(inst.as_host_ptr(), SwimbleStr::new(p), &mut r) },
        SWIMBLE_OK
    );
    m.deactivate(plugin.id).unwrap();
    flush();
    m.set_delegate(prev);
}
