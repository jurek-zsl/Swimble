//! Legacy `getMumblePlugin`/`getMumblePlugin2` positional plugins.
//!
//! # Contract
//!
//! * Legacy plugins expose C++ objects using `std::wstring`, so they are
//!   driven through a small C++ shim (`native/legacy_plugin.cpp`), never from
//!   Rust directly. The shim catches C++ exceptions so nothing unwinds into
//!   Rust.
//! * [`load`] validates `MUMBLE_PLUGIN_MAGIC` and the function table
//!   (`trylock`/`unlock`/`fetch`), picks up a valid `getMumblePlugin2`
//!   (`MUMBLE_PLUGIN_MAGIC_2`, version 2: `trylock` receives the running
//!   processes) and reads the short name/description (UTF-8).
//! * [`LegacyPlugin::fetch`] wraps `trylock`/`fetch`/`unlock`: while unlinked
//!   it tries to link (Mumble's poller does this once per second, so callers
//!   should not call `fetch` more often than that while [`LegacyPlugin::is_linked`]
//!   is false); a failed `fetch` unlocks and reports `None`. The frame's
//!   context is `shortname + '\0' + context`, as Mumble prefixes legacy
//!   contexts. The positional worker treats legacy and modern plugins alike.
//! * Calls are serialised per plugin inside the shim. Low practical value on
//!   macOS; the realistic positional test case is a modern "link" plugin.

use super::loader::Library;
use super::positional::PositionalFrame;
use super::HostError;
#[cfg(not(target_os = "ios"))]
use std::ffi::c_char;
use std::ffi::{c_int, c_void};

#[cfg(target_os = "ios")]
use ios_stubs::*;

#[cfg(not(target_os = "ios"))]
extern "C" {
    fn swimble_legacy_open(
        dl: *mut c_void,
        name: *mut c_char,
        name_cap: usize,
        name_len: *mut usize,
        desc: *mut c_char,
        desc_cap: usize,
        desc_len: *mut usize,
        err: *mut c_int,
    ) -> *mut c_void;
    fn swimble_legacy_has_plugin2(handle: *mut c_void) -> c_int;
    fn swimble_legacy_fetch(
        handle: *mut c_void,
        vectors: *mut f32,
        ctx: *mut c_char,
        ctx_cap: usize,
        ctx_len: *mut usize,
        ident: *mut c_char,
        ident_cap: usize,
        ident_len: *mut usize,
    ) -> c_int;
    fn swimble_legacy_is_linked(handle: *mut c_void) -> c_int;
    fn swimble_legacy_unlink(handle: *mut c_void);
    fn swimble_legacy_release(handle: *mut c_void);
}

/// iOS builds no C++ shim (plugins are macOS-only): legacy plugins are
/// always rejected there.
#[cfg(target_os = "ios")]
#[allow(clippy::too_many_arguments)]
mod ios_stubs {
    use std::ffi::{c_char, c_int, c_void};

    pub unsafe fn swimble_legacy_open(
        _dl: *mut c_void,
        _name: *mut c_char,
        _name_cap: usize,
        _name_len: *mut usize,
        _desc: *mut c_char,
        _desc_cap: usize,
        _desc_len: *mut usize,
        err: *mut c_int,
    ) -> *mut c_void {
        if !err.is_null() {
            *err = 1;
        }
        std::ptr::null_mut()
    }
    pub unsafe fn swimble_legacy_has_plugin2(_handle: *mut c_void) -> c_int {
        0
    }
    pub unsafe fn swimble_legacy_fetch(
        _handle: *mut c_void,
        _vectors: *mut f32,
        _ctx: *mut c_char,
        _ctx_cap: usize,
        _ctx_len: *mut usize,
        _ident: *mut c_char,
        _ident_cap: usize,
        _ident_len: *mut usize,
    ) -> c_int {
        0
    }
    pub unsafe fn swimble_legacy_is_linked(_handle: *mut c_void) -> c_int {
        0
    }
    pub unsafe fn swimble_legacy_unlink(_handle: *mut c_void) {}
    pub unsafe fn swimble_legacy_release(_handle: *mut c_void) {}
}

/// Name/description buffer size (longer strings are truncated).
const TEXT_CAP: usize = 1024;
/// Context buffer (Mumble caps plugin context at 256 bytes on the wire;
/// leave room so truncation is visible to the caller).
const CONTEXT_CAP: usize = 4096;
const IDENTITY_CAP: usize = 4096;

/// A loaded legacy plugin (opaque shim handle).
#[derive(Debug)]
pub struct LegacyPlugin {
    /// Shim handle (never dereferenced in Rust).
    pub handle: usize,
    pub name: String,
    /// `MumblePlugin::description` (UTF-8).
    pub description: String,
    /// The plugin exports a valid `getMumblePlugin2`.
    pub has_plugin2: bool,
}

fn text(buf: &[u8], len: usize) -> String {
    String::from_utf8_lossy(&buf[..len.min(buf.len())]).into_owned()
}

/// Validate and wrap a legacy plugin.
pub fn load(lib: &Library) -> Result<LegacyPlugin, HostError> {
    let mut name = vec![0u8; TEXT_CAP];
    let mut desc = vec![0u8; TEXT_CAP];
    let (mut name_len, mut desc_len, mut err) = (0usize, 0usize, 0 as c_int);
    // SAFETY: the shim only reads `lib.handle` through dlsym and writes at
    // most `cap` bytes into each buffer; it catches C++ exceptions.
    let h = unsafe {
        swimble_legacy_open(
            lib.handle as *mut c_void,
            name.as_mut_ptr().cast(),
            name.len(),
            &mut name_len,
            desc.as_mut_ptr().cast(),
            desc.len(),
            &mut desc_len,
            &mut err,
        )
    };
    if h.is_null() {
        let why = match err {
            1 => "no getMumblePlugin export",
            2 => "getMumblePlugin returned NULL",
            3 => "wrong legacy plugin magic (built for another compiler/platform)",
            4 => "incomplete legacy function table (trylock/unlock/fetch)",
            5 => "the plugin threw a C++ exception",
            _ => "invalid library handle",
        };
        return Err(HostError::Load(format!(
            "{}: legacy plugin rejected: {why}",
            lib.realpath.display()
        )));
    }
    // SAFETY: valid shim handle.
    let has_plugin2 = unsafe { swimble_legacy_has_plugin2(h) } != 0;
    Ok(LegacyPlugin {
        handle: h as usize,
        name: text(&name, name_len),
        description: text(&desc, desc_len),
        has_plugin2,
    })
}

impl LegacyPlugin {
    fn ptr(&self) -> *mut c_void {
        self.handle as *mut c_void
    }

    /// One positional sample, or `None` while unlinked (see module docs).
    pub fn fetch(&self) -> Option<PositionalFrame> {
        let mut v = [0f32; 18];
        let mut ctx = vec![0u8; CONTEXT_CAP];
        let mut ident = vec![0u8; IDENTITY_CAP];
        let (mut ctx_len, mut ident_len) = (0usize, 0usize);
        // SAFETY: valid shim handle; buffers sized as passed; the shim
        // serialises calls and catches exceptions.
        let r = unsafe {
            swimble_legacy_fetch(
                self.ptr(),
                v.as_mut_ptr(),
                ctx.as_mut_ptr().cast(),
                ctx.len(),
                &mut ctx_len,
                ident.as_mut_ptr().cast(),
                ident.len(),
                &mut ident_len,
            )
        };
        if r != 1 {
            return None;
        }
        let mut context = self.name.as_bytes().to_vec();
        context.push(0);
        context.extend_from_slice(&ctx[..ctx_len.min(ctx.len())]);
        let three = |i: usize| [v[i], v[i + 1], v[i + 2]];
        Some(PositionalFrame {
            plugin: None,
            avatar_pos: three(0),
            avatar_dir: three(3),
            avatar_axis: three(6),
            camera_pos: three(9),
            camera_dir: three(12),
            camera_axis: three(15),
            context,
            identity: text(&ident, ident_len),
        })
    }

    /// Whether the last `trylock` succeeded and no fetch failed since.
    pub fn is_linked(&self) -> bool {
        // SAFETY: valid shim handle.
        unsafe { swimble_legacy_is_linked(self.ptr()) != 0 }
    }

    /// Unlink (calls the plugin's `unlock` when linked).
    pub fn unlink(&self) {
        // SAFETY: valid shim handle.
        unsafe { swimble_legacy_unlink(self.ptr()) }
    }
}

impl Drop for LegacyPlugin {
    fn drop(&mut self) {
        // SAFETY: the handle came from swimble_legacy_open and is released
        // exactly once (LegacyPlugin is not Clone). The library stays loaded.
        unsafe { swimble_legacy_release(self.ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::loader::{self, fixtures::build};

    fn counter(lib: &Library, name: &str) -> i32 {
        let c = std::ffi::CString::new(name).unwrap();
        // SAFETY: fixture exports `int name(void)`.
        unsafe {
            let p = libc::dlsym(lib.handle as *mut c_void, c.as_ptr());
            assert!(!p.is_null(), "{name}");
            let f: unsafe extern "C" fn() -> c_int = std::mem::transmute(p);
            f()
        }
    }

    #[test]
    fn loads_and_fetches_legacy_plugin() {
        let lib = loader::open(&build("legacy_plugin.cpp", "legacy_fetch", &[])).unwrap();
        let p = load(&lib).unwrap();
        assert_eq!(p.name, "Legacy Fixture \u{e9}");
        assert_eq!(p.description, "Legacy fixture plugin");
        assert!(!p.has_plugin2);
        assert!(!p.is_linked());

        let f = p.fetch().expect("linked and fetched");
        assert!(p.is_linked());
        assert_eq!(f.avatar_pos, [1.0, 2.0, 3.0]);
        assert_eq!(f.avatar_dir, [0.0, 0.0, 1.0]);
        assert_eq!(f.avatar_axis, [0.0, 1.0, 0.0]);
        assert_eq!(f.camera_pos, [4.0, 5.0, 6.0]);
        assert_eq!(f.camera_dir, [0.0, 0.0, 1.0]);
        assert_eq!(f.camera_axis, [0.0, 1.0, 0.0]);
        // Prefix (short name) + NUL + binary-safe context.
        let mut ctx = "Legacy Fixture \u{e9}".as_bytes().to_vec();
        ctx.push(0);
        ctx.extend_from_slice(b"ctx\0bin");
        assert_eq!(f.context, ctx);
        assert_eq!(f.identity, "player-\u{e9}");

        // The fixture's 3rd fetch fails: unlock is called and we unlink.
        assert!(p.fetch().is_some());
        assert_eq!(counter(&lib, "fixture_unlocks"), 0);
        assert!(p.fetch().is_none());
        assert!(!p.is_linked());
        assert_eq!(counter(&lib, "fixture_unlocks"), 1);
        assert_eq!(counter(&lib, "fixture_fetches"), 3);

        // Relinks on the next fetch; explicit unlink unlocks once.
        assert!(p.fetch().is_some());
        p.unlink();
        assert!(!p.is_linked());
        p.unlink();
        assert_eq!(counter(&lib, "fixture_unlocks"), 2);
        // Drop while linked unlocks too.
        assert!(p.fetch().is_some());
        drop(p);
        assert_eq!(counter(&lib, "fixture_unlocks"), 3);
    }

    extern "C" {
        fn swimble_legacy_test_wide(
            text: *const std::ffi::c_char,
            len: usize,
            out: *mut u32,
            cap: usize,
        ) -> usize;
        #[cfg(not(target_os = "macos"))]
        fn swimble_legacy_test_process_name(
            exe: *const std::ffi::c_char,
            exe_len: usize,
            cmdline: *const std::ffi::c_char,
            cmd_len: usize,
            buf: *mut std::ffi::c_char,
            cap: usize,
            len: *mut usize,
        ) -> c_int;
    }

    fn wide(bytes: &[u8]) -> Vec<u32> {
        // SAFETY: valid buffers with their lengths.
        unsafe {
            let n = swimble_legacy_test_wide(
                bytes.as_ptr().cast(),
                bytes.len(),
                std::ptr::null_mut(),
                0,
            );
            let mut out = vec![0u32; n];
            let m =
                swimble_legacy_test_wide(bytes.as_ptr().cast(), bytes.len(), out.as_mut_ptr(), n);
            assert_eq!(m, n);
            out
        }
    }

    fn chars(s: &str) -> Vec<u32> {
        s.chars().map(|c| c as u32).collect()
    }

    #[test]
    fn process_names_decode_as_utf8() {
        let long = "RocketLeague.exe-with-a-very-long-name";
        assert_eq!(wide(long.as_bytes()), chars(long));
        for s in ["caf\u{e9}.exe", "\u{6e38}\u{620f}", "\u{1f3ae}game", ""] {
            assert_eq!(wide(s.as_bytes()), chars(s), "{s:?}");
        }
        // Malformed input never yields negative/garbage code points.
        assert_eq!(wide(b"a\xffb"), vec![0x61, 0xfffd, 0x62]);
        assert_eq!(wide(b"\xc3"), vec![0xfffd]); // truncated
        assert_eq!(wide(b"\xc0\xaf"), vec![0xfffd]); // overlong '/'
        assert_eq!(wide(b"\xed\xa0\x80"), vec![0xfffd]); // surrogate
        assert_eq!(wide(b"\xf4\x90\x80\x80"), vec![0xfffd]); // > U+10FFFF
        assert_eq!(wide(b"\xe2\x82x"), vec![0xfffd, 0x78]);
    }

    #[cfg(not(target_os = "macos"))]
    fn process_name(exe: &str, cmdline: &[u8]) -> String {
        let mut buf = [0u8; 512];
        let mut len = 0usize;
        // SAFETY: valid buffers with their lengths.
        let ok = unsafe {
            swimble_legacy_test_process_name(
                exe.as_ptr().cast(),
                exe.len(),
                cmdline.as_ptr().cast(),
                cmdline.len(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut len,
            )
        };
        assert_eq!(ok, 1);
        String::from_utf8(buf[..len].to_vec()).unwrap()
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn linux_process_names_follow_mumble() {
        // exe basename, not the 15-char comm.
        assert_eq!(
            process_name("/opt/games/RocketLeague.exe", b""),
            "RocketLeague.exe"
        );
        assert_eq!(process_name("/usr/bin/caf\u{e9}", b""), "caf\u{e9}");
        // Wine: argv[0] after the last backslash.
        assert_eq!(
            process_name(
                "/usr/bin/wine64-preloader",
                b"C:\\Program Files\\Game\\GameClient-Win64-Shipping.exe\0-arg\0"
            ),
            "GameClient-Win64-Shipping.exe"
        );
        assert_eq!(
            process_name("/usr/lib/wine/wine-preloader", b"game.exe\0x"),
            "game.exe"
        );
        // Linux the standard way: real process map contains this test binary
        // under its full exe basename (exercised end to end below).
        let exe = std::fs::read_link("/proc/self/exe").unwrap();
        let base = exe.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(process_name(&exe.to_string_lossy(), b""), base);
    }

    #[test]
    fn plugin2_trylock_receives_process_map() {
        let lib =
            loader::open(&build("legacy_plugin.cpp", "legacy_p2", &["WITH_PLUGIN2"])).unwrap();
        let p = load(&lib).unwrap();
        assert!(p.has_plugin2);
        assert!(p.fetch().is_some());
    }

    #[test]
    fn never_linking_plugin_yields_none() {
        let lib = loader::open(&build(
            "legacy_plugin.cpp",
            "legacy_nolink",
            &["NEVER_LINK"],
        ))
        .unwrap();
        let p = load(&lib).unwrap();
        assert!(p.fetch().is_none());
        assert!(!p.is_linked());
        assert_eq!(counter(&lib, "fixture_fetches"), 0);
    }

    #[test]
    fn rejects_bad_magic_incomplete_table_and_modern_plugins() {
        for (variant, define, needle) in [
            ("legacy_badmagic", "BAD_MAGIC", "magic"),
            ("legacy_nullfetch", "NULL_FETCH", "incomplete"),
        ] {
            let lib = loader::open(&build("legacy_plugin.cpp", variant, &[define])).unwrap();
            match load(&lib) {
                Err(HostError::Load(msg)) => assert!(msg.contains(needle), "{msg}"),
                other => panic!("{other:?}"),
            }
        }
        let lib = loader::open(&build("probe_plugin.c", "probe12", &["API_MINOR=2"])).unwrap();
        match load(&lib) {
            Err(HostError::Load(msg)) => assert!(msg.contains("no getMumblePlugin"), "{msg}"),
            other => panic!("{other:?}"),
        }
    }
}
