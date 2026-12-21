//! Swimble media services (workstream G) through the real C ABI.
//!
//! `tests/fixtures/media_plugin.c` is compiled with `cc`, opened with
//! `dlopen` and activated through the global plugin manager with the
//! extension handshake. The fixture pushes I420 frames into a video surface
//! (presented through a fake Swift video bridge installed here), feeds a
//! transmitted 1 kHz tone into an audio source (read back with
//! `mix_transmitted`), and runs a capture stream whose sink logs every
//! callback while the test plays Swift's part through the C bridge.

use mumble_core::plugin_host::binding::BindingPolicy;
use mumble_core::plugin_host::bridge::{
    swimble_bridge_install, swimble_capture_deliver_audio, swimble_capture_deliver_video,
    swimble_capture_end, SwimbleVideoBridgeV1,
};
use mumble_core::plugin_host::connections::{ConnId, HostConnection};
use mumble_core::plugin_host::dispatcher::plugin_main;
use mumble_core::plugin_host::ext::abi::*;
use mumble_core::plugin_host::ext::services;
use mumble_core::plugin_host::loader::PluginSymbols;
use mumble_core::plugin_host::testing::{self, FakeConnection, RecordingDelegate};
use mumble_core::plugin_host::{manager, Activation};
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

fn build_fixture() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join(format!("swimble-media-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("fixture dir");
    let ext = if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    let out = dir.join(format!("libmedia_plugin.{ext}"));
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
        .arg(root.join("tests/fixtures/media_plugin.c"))
        .arg("-o")
        .arg(&out)
        .args(["-lpthread", "-lm"])
        .output()
        .expect("run cc");
    assert!(
        output.status.success(),
        "compiling media_plugin.c failed:\n{}",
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

    fn call_ii(&self, name: &str, a: i32, b: i32) {
        let f: unsafe extern "C" fn(i32, i32) = self.sym(name).expect(name);
        unsafe { f(a, b) }
    }

    fn u64(&self, name: &str) -> u64 {
        let f: unsafe extern "C" fn() -> u64 = self.sym(name).expect(name);
        unsafe { f() }
    }

    fn log(&self) -> Vec<String> {
        let f: unsafe extern "C" fn() -> *const c_char = self.sym("media_log").unwrap();
        // SAFETY: NUL-terminated static buffer.
        let s = unsafe { CStr::from_ptr(f()) }
            .to_string_lossy()
            .into_owned();
        self.call("media_clear");
        s.lines().map(str::to_string).collect()
    }
}

fn flush() {
    plugin_main().call_api(|| ()).unwrap();
}

// -- fake Swift video bridge ---------------------------------------------------

struct Presented {
    surface: u64,
    width: u32,
    height: u32,
    rotation: u32,
    pts: i64,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

static PRESENTED: Mutex<Vec<Presented>> = Mutex::new(Vec::new());

unsafe extern "C" fn present_i420(
    _ctx: *mut c_void,
    surface: u64,
    y: *const u8,
    u: *const u8,
    v: *const u8,
    sy: i32,
    su: i32,
    sv: i32,
    w: u32,
    h: u32,
    rotation: u32,
    pts: i64,
) {
    let (w_, h_) = (w as usize, h as usize);
    let (cw, ch) = (w_.div_ceil(2), h_.div_ceil(2));
    let plane = |p: *const u8, stride: i32, width: usize, rows: usize| {
        let mut out = Vec::with_capacity(width * rows);
        for r in 0..rows {
            out.extend_from_slice(std::slice::from_raw_parts(
                p.add(r * stride as usize),
                width,
            ));
        }
        out
    };
    PRESENTED.lock().unwrap().push(Presented {
        surface,
        width: w,
        height: h,
        rotation,
        pts,
        y: plane(y, sy, w_, h_),
        u: plane(u, su, cw, ch),
        v: plane(v, sv, cw, ch),
    });
}

#[test]
fn media_services_through_c_abi() {
    let _g = testing::fake_lock();
    let lib = Lib::open(build_fixture());
    let m = manager();
    let delegate = RecordingDelegate::new();
    m.set_delegate(Some(delegate.clone()));
    let table = SwimbleVideoBridgeV1 {
        struct_size: std::mem::size_of::<SwimbleVideoBridgeV1>() as u32,
        ctx: std::ptr::null_mut(),
        present_pixel_buffer: None,
        present_i420: Some(present_i420),
    };
    assert_eq!(unsafe { swimble_bridge_install(&table) }, SWIMBLE_OK);

    let conn = FakeConnection::new();
    conn.update(|s| s.synchronized = true);
    let conn_dyn: Arc<dyn HostConnection> = conn.clone();
    let cid = m.connections.register(&conn_dyn, 1);

    let key = "media-fixture";
    let granted = SWIMBLE_CAP_VIDEO
        | SWIMBLE_CAP_AUDIO_SOURCE
        | SWIMBLE_CAP_AUDIO_TRANSMIT
        | SWIMBLE_CAP_CAPTURE_CAMERA;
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
    assert!(plugin.attachment().is_some());
    let log = lib.log();
    assert!(log.contains(&"init attached=1".to_string()), "{log:?}");

    lib.call("media_services");
    let log = lib.log();
    for svc in [
        SWIMBLE_SERVICE_VIDEO,
        SWIMBLE_SERVICE_AUDIO,
        SWIMBLE_SERVICE_CAPTURE,
    ] {
        assert!(log.contains(&format!("svc {svc} 0 1")), "{svc}: {log:#?}");
    }

    // -- video -----------------------------------------------------------------
    delegate.take();
    lib.call_ii("media_video", cid.raw(), 3);
    let surface = lib.u64("media_surface");
    let log = lib.log();
    assert!(
        log.contains(&format!("video.create 0 {surface}")),
        "{log:#?}"
    );
    assert!(log.contains(&format!("video.create.bad {SWIMBLE_INVALID_ARG}")));
    for f in 0..3 {
        assert!(log.contains(&format!("video.push {f} 0")), "{log:#?}");
    }
    assert!(log.contains(&format!("video.push.rotation {SWIMBLE_INVALID_ARG}")));
    assert_eq!(
        delegate.take(),
        vec![format!(
            r#"surface_created:{key}:{surface}:{}:{{"kind":"camera","label":"Fixture cam"}}"#,
            cid.raw()
        )]
    );
    {
        let frames = PRESENTED.lock().unwrap();
        let mine: Vec<&Presented> = frames.iter().filter(|p| p.surface == surface).collect();
        // Pushes happen on one thread, so no frame was replaced.
        assert_eq!(mine.len(), 3);
        for (f, p) in mine.iter().enumerate() {
            assert_eq!(
                (p.width, p.height, p.rotation, p.pts),
                (64, 48, 90, 1000 * f as i64)
            );
            for r in 0..48 {
                for c in 0..64 {
                    assert_eq!(p.y[r * 64 + c], (f + r + c) as u8);
                }
            }
            for r in 0..24 {
                for c in 0..32 {
                    assert_eq!(p.u[r * 32 + c], (100 + f + r) as u8);
                    assert_eq!(p.v[r * 32 + c], (200 + f + c) as u8);
                }
            }
        }
    }
    services::video::surface_visibility(key, surface, true, 320, 240, 2.0).unwrap();
    flush();
    let log = lib.log();
    let vis = format!(
        r#"ev {SWIMBLE_EV_SURFACE_VISIBILITY} {} {surface} 1 {{"height":240,"scale":2.0,"visible":true,"width":320}}"#,
        cid.raw()
    );
    assert!(log.contains(&vis), "{log:#?}");
    lib.call("media_video_end");
    let log = lib.log();
    assert!(log.contains(&"video.end 0".to_string()), "{log:#?}");
    assert!(log.contains(&format!("video.end.again {SWIMBLE_NOT_FOUND}")));
    assert_eq!(
        delegate.take(),
        vec![format!("surface_ended:{key}:{surface}")]
    );

    // -- audio: a transmitted tone ---------------------------------------------
    lib.call_ii("media_tone", -1, 100);
    let log = lib.log();
    assert!(
        log.iter().any(|l| l.starts_with("audio.create 0 ")),
        "{log:#?}"
    );
    assert!(log.contains(&"audio.pushed 10".to_string()), "{log:#?}");
    assert!(
        !log.iter().any(|l| l.starts_with("audio.push ")),
        "{log:#?}"
    );
    assert!(log.contains(&format!("audio.push.null {SWIMBLE_INVALID_ARG}")));
    // Nothing for other connections.
    let mut other = vec![0.0f32; 960];
    assert!(!services::audio::mix_transmitted(
        ConnId(cid.raw() + 1000),
        &mut other
    ));
    // The tone comes out of the encoder path, 20 ms at a time, mixed onto
    // the mic signal.
    let mut all = Vec::new();
    for _ in 0..5 {
        let mut frame = vec![0.0f32; 960];
        assert!(services::audio::mix_transmitted(cid, &mut frame));
        all.extend_from_slice(&frame);
    }
    for (n, &s) in all.iter().enumerate() {
        let expect = 0.5 * (2.0 * std::f64::consts::PI * 1000.0 * n as f64 / 48_000.0).sin();
        assert!(
            (f64::from(s) - expect).abs() < 1e-4,
            "sample {n}: {s} vs {expect}"
        );
    }
    let mut frame = vec![0.0f32; 960];
    assert!(
        !services::audio::mix_transmitted(cid, &mut frame),
        "queue drained"
    );
    lib.call("media_tone_end");
    assert!(lib.log().contains(&"audio.destroy 0".to_string()));

    // -- capture -----------------------------------------------------------------
    services::capture::set_devices(r#"[{"id":"cam0","kind":"camera","name":"Test Cam"}]"#).unwrap();
    lib.call("media_capture");
    let stream = lib.u64("media_stream");
    let log = lib.log();
    assert!(
        log.contains(&format!("capture.start 0 {stream}")),
        "{log:#?}"
    );
    assert!(log.contains(&format!("capture.start.audio {SWIMBLE_DENIED}")));
    // Declaring a screen chip needs CAPTURE_SCREEN, which is not granted.
    assert!(log.contains(&format!("capture.declare {SWIMBLE_DENIED}")));
    assert!(log.contains(
        &r#"capture.devices 0 [{"id":"cam0","kind":"camera","name":"Test Cam"}]"#.to_string()
    ));
    assert_eq!(
        delegate.take(),
        vec![format!(
            r#"capture_request:{key}:{stream}:{{"fps":30,"kind":"camera"}}"#
        )]
    );
    // Swift's capture service plays its part.
    services::capture::capture_started(
        key,
        stream,
        r#"{"kind":"camera","label":"Test Cam","width":1280,"height":720,"rate":30}"#,
    )
    .unwrap();
    flush(); // events arrive on plugin-main; sink callbacks run inline
    assert_eq!(
        unsafe {
            swimble_capture_deliver_video(stream, 0xABC0 as *mut c_void, 33_000, SWIMBLE_FRAME_KEY)
        },
        SWIMBLE_OK
    );
    let pcm = [0.25f32; 960];
    assert_eq!(
        unsafe { swimble_capture_deliver_audio(stream, pcm.as_ptr(), 480, 2, 48_000, 34_000) },
        SWIMBLE_OK
    );
    lib.call("media_capture_stop");
    assert_eq!(
        delegate.take(),
        vec![format!("capture_stop:{key}:{stream}")]
    );
    assert_eq!(swimble_capture_end(stream, SWIMBLE_OK), SWIMBLE_OK);
    assert_eq!(swimble_capture_end(stream, SWIMBLE_OK), SWIMBLE_NOT_FOUND);
    assert_eq!(
        unsafe { swimble_capture_deliver_video(stream, 0xABC0 as *mut c_void, 0, 0) },
        SWIMBLE_NOT_FOUND
    );
    services::capture::capture_ended(key, stream, SWIMBLE_OK).unwrap();
    flush();
    let log = lib.log();
    let expected = vec![
        format!(
            r#"ev {SWIMBLE_EV_CAPTURE_STARTED} -1 {stream} 0 {{"height":720,"kind":"camera","label":"Test Cam","rate":30,"width":1280}}"#
        ),
        format!("sink.video cam {} 33000 {SWIMBLE_FRAME_KEY}", 0xABC0),
        "sink.audio cam 480 2 48000 34000 0.25".to_string(),
        "capture.stop 0".to_string(),
        "sink.ended cam 0".to_string(),
        format!(r#"ev {SWIMBLE_EV_CAPTURE_ENDED} -1 {stream} 0 {{"reason":"stopped"}}"#),
    ];
    assert_eq!(log, expected);

    // -- detach: live surfaces end, sources and streams are torn down ----------
    lib.call_ii("media_video", -1, 1);
    let surface2 = lib.u64("media_surface");
    lib.call_ii("media_tone", cid.raw(), 10);
    lib.call("media_capture");
    let stream2 = lib.u64("media_stream");
    lib.log();
    delegate.take();
    m.deactivate(plugin.id).unwrap();
    let calls = delegate.take();
    assert!(
        calls.contains(&format!("surface_ended:{key}:{surface2}")),
        "{calls:#?}"
    );
    assert!(
        calls.contains(&format!("capture_stop:{key}:{stream2}")),
        "{calls:#?}"
    );
    let log = lib.log();
    assert!(
        log.contains(&format!("sink.ended cam {SWIMBLE_DETACHED}")),
        "{log:#?}"
    );
    let ended = log
        .iter()
        .position(|l| l.starts_with("sink.ended"))
        .unwrap();
    let detach = log.iter().position(|l| l == "detach").unwrap();
    assert!(ended < detach, "on_ended before on_detach: {log:#?}");
    assert!(services::video::surfaces_of(key).is_empty());
    assert!(services::capture::streams_of(key).is_empty());
    assert!(services::audio::sources()
        .iter()
        .all(|s| s.plugin_key != key));
    let mut frame = vec![0.0f32; 960];
    assert!(!services::audio::mix_transmitted(cid, &mut frame));

    assert_eq!(
        unsafe { swimble_bridge_install(std::ptr::null()) },
        SWIMBLE_OK
    );
    m.set_delegate(None);
    m.connections.retire(cid);
}
