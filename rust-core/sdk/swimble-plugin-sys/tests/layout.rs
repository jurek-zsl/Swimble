//! Layout, constant and signature tests of `swimble-plugin-sys` against the C
//! headers (`rust-core/native/MumblePlugin.h`, `rust-core/include/swimble_plugin.h`).
//!
//! These are the host's own layout tests (`plugin_host::mumble_ffi` and
//! `plugin_host::ext::abi`), run against the SDK's copies of the mirrors with
//! the same C fixtures, so SDK and host are proven layout-identical.
//! Signature tests need `clang` and are skipped with a notice without it.

#![allow(non_snake_case, clippy::unnecessary_cast)]

#[allow(dead_code)]
pub mod c_layout {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// `rust-core/`: the fixtures and headers are shared with the host's own
    /// layout tests, so the SDK is checked against exactly the same C code.
    fn rust_core_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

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
        let root = rust_core_dir();
        let dir = std::env::temp_dir().join(format!(
            "swimble-sys-layout-{}-{}",
            std::process::id(),
            fixture.replace('.', "_")
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let exe = dir.join("layout");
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
        let root = rust_core_dir();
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
        let root = rust_core_dir();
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

mod mumble_layout {
    use crate::c_layout::{compare_layout, Layout};
    use std::mem::{offset_of, size_of};
    use swimble_plugin_sys::*;

    macro_rules! api_fields {
        ($out:ident, $ty:ident) => {
            api_fields!(@ $out, $ty; freeMemory, getActiveServerConnection, isConnectionSynchronized,
                getLocalUserID, getUserName, getChannelName, getAllUsers, getAllChannels, getChannelOfUser,
                getUsersInChannel, getLocalUserTransmissionMode, isUserLocallyMuted, isLocalUserMuted,
                isLocalUserDeafened, getUserHash, getServerHash, getUserComment, getChannelDescription,
                requestLocalUserTransmissionMode, requestUserMove, requestMicrophoneActivationOvewrite,
                requestLocalMute, requestLocalUserMute, requestLocalUserDeaf, requestSetLocalUserComment,
                findUserByName, findChannelByName, getMumbleSetting_bool, getMumbleSetting_int,
                getMumbleSetting_double, getMumbleSetting_string, setMumbleSetting_bool, setMumbleSetting_int,
                setMumbleSetting_double, setMumbleSetting_string, sendData, log, playSample)
        };
        (@ $out:ident, $ty:ident; $($f:ident),*) => {
            $out.push((stringify!($ty).to_string(), size_of::<$ty>()));
            $( $out.push((format!("{}.{}", stringify!($ty), stringify!($f)), offset_of!($ty, $f))); )*
        };
    }

    #[allow(clippy::unnecessary_cast)] // Uniform `as i64` over mixed types.
    fn rust_layout() -> Layout {
        let mut v: Layout = vec![
            ("MumbleVersion".into(), size_of::<MumbleVersion>()),
            (
                "MumbleVersion.major".into(),
                offset_of!(MumbleVersion, major),
            ),
            (
                "MumbleVersion.minor".into(),
                offset_of!(MumbleVersion, minor),
            ),
            (
                "MumbleVersion.patch".into(),
                offset_of!(MumbleVersion, patch),
            ),
            (
                "MumbleStringWrapper".into(),
                size_of::<MumbleStringWrapper>(),
            ),
            (
                "MumbleStringWrapper.data".into(),
                offset_of!(MumbleStringWrapper, data),
            ),
            (
                "MumbleStringWrapper.size".into(),
                offset_of!(MumbleStringWrapper, size),
            ),
            (
                "MumbleStringWrapper.needsReleasing".into(),
                offset_of!(MumbleStringWrapper, needsReleasing),
            ),
            ("mumble_error_t".into(), size_of::<mumble_error_t>()),
            (
                "mumble_talking_state_t".into(),
                size_of::<mumble_talking_state_t>(),
            ),
            (
                "mumble_transmission_mode_t".into(),
                size_of::<mumble_transmission_mode_t>(),
            ),
            (
                "mumble_settings_key_t".into(),
                size_of::<mumble_settings_key_t>(),
            ),
            ("mumble_keycode_t".into(), size_of::<mumble_keycode_t>()),
        ];
        api_fields!(v, MumbleAPI_v_1_0_x);
        api_fields!(v, MumbleAPI_v_1_2_x);
        // Every enum value of MumblePlugin.h.
        let c = |n: &str, val: i64| (format!("#{n}"), val as usize);
        v.extend([
            c("MUMBLE_EC_INTERNAL_ERROR", ErrorCode::INTERNAL_ERROR as i64),
            c("MUMBLE_EC_GENERIC_ERROR", ErrorCode::GENERIC_ERROR as i64),
            c("MUMBLE_EC_OK", ErrorCode::OK as i64),
            c(
                "MUMBLE_EC_POINTER_NOT_FOUND",
                ErrorCode::POINTER_NOT_FOUND as i64,
            ),
            c(
                "MUMBLE_EC_NO_ACTIVE_CONNECTION",
                ErrorCode::NO_ACTIVE_CONNECTION as i64,
            ),
            c("MUMBLE_EC_USER_NOT_FOUND", ErrorCode::USER_NOT_FOUND as i64),
            c(
                "MUMBLE_EC_CHANNEL_NOT_FOUND",
                ErrorCode::CHANNEL_NOT_FOUND as i64,
            ),
            c(
                "MUMBLE_EC_CONNECTION_NOT_FOUND",
                ErrorCode::CONNECTION_NOT_FOUND as i64,
            ),
            c(
                "MUMBLE_EC_UNKNOWN_TRANSMISSION_MODE",
                ErrorCode::UNKNOWN_TRANSMISSION_MODE as i64,
            ),
            c(
                "MUMBLE_EC_AUDIO_NOT_AVAILABLE",
                ErrorCode::AUDIO_NOT_AVAILABLE as i64,
            ),
            c("MUMBLE_EC_INVALID_SAMPLE", ErrorCode::INVALID_SAMPLE as i64),
            c(
                "MUMBLE_EC_INVALID_PLUGIN_ID",
                ErrorCode::INVALID_PLUGIN_ID as i64,
            ),
            c(
                "MUMBLE_EC_INVALID_MUTE_TARGET",
                ErrorCode::INVALID_MUTE_TARGET as i64,
            ),
            c(
                "MUMBLE_EC_CONNECTION_UNSYNCHRONIZED",
                ErrorCode::CONNECTION_UNSYNCHRONIZED as i64,
            ),
            c(
                "MUMBLE_EC_INVALID_API_VERSION",
                ErrorCode::INVALID_API_VERSION as i64,
            ),
            c(
                "MUMBLE_EC_UNSYNCHRONIZED_BLOB",
                ErrorCode::UNSYNCHRONIZED_BLOB as i64,
            ),
            c(
                "MUMBLE_EC_UNKNOWN_SETTINGS_KEY",
                ErrorCode::UNKNOWN_SETTINGS_KEY as i64,
            ),
            c(
                "MUMBLE_EC_WRONG_SETTINGS_TYPE",
                ErrorCode::WRONG_SETTINGS_TYPE as i64,
            ),
            c(
                "MUMBLE_EC_SETTING_WAS_REMOVED",
                ErrorCode::SETTING_WAS_REMOVED as i64,
            ),
            c("MUMBLE_EC_DATA_TOO_BIG", ErrorCode::DATA_TOO_BIG as i64),
            c(
                "MUMBLE_EC_DATA_ID_TOO_LONG",
                ErrorCode::DATA_ID_TOO_LONG as i64,
            ),
            c(
                "MUMBLE_EC_API_REQUEST_TIMEOUT",
                ErrorCode::API_REQUEST_TIMEOUT as i64,
            ),
            c(
                "MUMBLE_EC_OPERATION_UNSUPPORTED_BY_SERVER",
                ErrorCode::OPERATION_UNSUPPORTED_BY_SERVER as i64,
            ),
            c("MUMBLE_TS_INVALID", TalkingState::INVALID as i64),
            c("MUMBLE_TS_PASSIVE", TalkingState::PASSIVE as i64),
            c("MUMBLE_TS_TALKING", TalkingState::TALKING as i64),
            c("MUMBLE_TS_WHISPERING", TalkingState::WHISPERING as i64),
            c("MUMBLE_TS_SHOUTING", TalkingState::SHOUTING as i64),
            c(
                "MUMBLE_TS_TALKING_MUTED",
                TalkingState::TALKING_MUTED as i64,
            ),
            c("MUMBLE_TM_CONTINOUS", TransmissionMode::CONTINOUS as i64),
            c(
                "MUMBLE_TM_VOICE_ACTIVATION",
                TransmissionMode::VOICE_ACTIVATION as i64,
            ),
            c(
                "MUMBLE_TM_PUSH_TO_TALK",
                TransmissionMode::PUSH_TO_TALK as i64,
            ),
            c("MUMBLE_SK_INVALID", SettingsKey::INVALID as i64),
            c(
                "MUMBLE_SK_AUDIO_INPUT_VOICE_HOLD",
                SettingsKey::AUDIO_INPUT_VOICE_HOLD as i64,
            ),
            c(
                "MUMBLE_SK_AUDIO_INPUT_VAD_SILENCE_THRESHOLD",
                SettingsKey::AUDIO_INPUT_VAD_SILENCE_THRESHOLD as i64,
            ),
            c(
                "MUMBLE_SK_AUDIO_INPUT_VAD_SPEECH_THRESHOLD",
                SettingsKey::AUDIO_INPUT_VAD_SPEECH_THRESHOLD as i64,
            ),
            c(
                "MUMBLE_SK_AUDIO_OUTPUT_PA_MINIMUM_DISTANCE",
                SettingsKey::AUDIO_OUTPUT_PA_MINIMUM_DISTANCE as i64,
            ),
            c(
                "MUMBLE_SK_AUDIO_OUTPUT_PA_MAXIMUM_DISTANCE",
                SettingsKey::AUDIO_OUTPUT_PA_MAXIMUM_DISTANCE as i64,
            ),
            c(
                "MUMBLE_SK_AUDIO_OUTPUT_PA_BLOOM",
                SettingsKey::AUDIO_OUTPUT_PA_BLOOM as i64,
            ),
            c(
                "MUMBLE_SK_AUDIO_OUTPUT_PA_MINIMUM_VOLUME",
                SettingsKey::AUDIO_OUTPUT_PA_MINIMUM_VOLUME as i64,
            ),
            c("MUMBLE_PDEC_OK", PositionalDataErrorCode::OK as i64),
            c(
                "MUMBLE_PDEC_ERROR_TEMP",
                PositionalDataErrorCode::ERROR_TEMP as i64,
            ),
            c(
                "MUMBLE_PDEC_ERROR_PERM",
                PositionalDataErrorCode::ERROR_PERM as i64,
            ),
            c("MUMBLE_FEATURE_NONE", Feature::NONE as i64),
            c("MUMBLE_FEATURE_POSITIONAL", Feature::POSITIONAL as i64),
            c("MUMBLE_FEATURE_AUDIO", Feature::AUDIO as i64),
            c("MUMBLE_KC_INVALID", KeyCode::INVALID as i64),
            c("MUMBLE_KC_NULL", KeyCode::NULL as i64),
            c("MUMBLE_KC_END", KeyCode::END as i64),
            c("MUMBLE_KC_LEFT", KeyCode::LEFT as i64),
            c("MUMBLE_KC_RIGHT", KeyCode::RIGHT as i64),
            c("MUMBLE_KC_UP", KeyCode::UP as i64),
            c("MUMBLE_KC_DOWN", KeyCode::DOWN as i64),
            c("MUMBLE_KC_DELETE", KeyCode::DELETE as i64),
            c("MUMBLE_KC_BACKSPACE", KeyCode::BACKSPACE as i64),
            c("MUMBLE_KC_TAB", KeyCode::TAB as i64),
            c("MUMBLE_KC_ENTER", KeyCode::ENTER as i64),
            c("MUMBLE_KC_ESCAPE", KeyCode::ESCAPE as i64),
            c("MUMBLE_KC_PAGE_UP", KeyCode::PAGE_UP as i64),
            c("MUMBLE_KC_PAGE_DOWN", KeyCode::PAGE_DOWN as i64),
            c("MUMBLE_KC_SHIFT", KeyCode::SHIFT as i64),
            c("MUMBLE_KC_CONTROL", KeyCode::CONTROL as i64),
            c("MUMBLE_KC_META", KeyCode::META as i64),
            c("MUMBLE_KC_ALT", KeyCode::ALT as i64),
            c("MUMBLE_KC_ALT_GR", KeyCode::ALT_GR as i64),
            c("MUMBLE_KC_CAPSLOCK", KeyCode::CAPSLOCK as i64),
            c("MUMBLE_KC_NUMLOCK", KeyCode::NUMLOCK as i64),
            c("MUMBLE_KC_SUPER", KeyCode::SUPER as i64),
            c("MUMBLE_KC_HOME", KeyCode::HOME as i64),
            c("MUMBLE_KC_PRINT", KeyCode::PRINT as i64),
            c("MUMBLE_KC_SCROLLLOCK", KeyCode::SCROLLLOCK as i64),
            c("MUMBLE_KC_SPACE", KeyCode::SPACE as i64),
            c(
                "MUMBLE_KC_EXCLAMATION_MARK",
                KeyCode::EXCLAMATION_MARK as i64,
            ),
            c("MUMBLE_KC_DOUBLE_QUOTE", KeyCode::DOUBLE_QUOTE as i64),
            c("MUMBLE_KC_HASHTAG", KeyCode::HASHTAG as i64),
            c("MUMBLE_KC_DOLLAR", KeyCode::DOLLAR as i64),
            c("MUMBLE_KC_PERCENT", KeyCode::PERCENT as i64),
            c("MUMBLE_KC_AMPERSAND", KeyCode::AMPERSAND as i64),
            c("MUMBLE_KC_SINGLE_QUOTE", KeyCode::SINGLE_QUOTE as i64),
            c(
                "MUMBLE_KC_OPEN_PARENTHESIS",
                KeyCode::OPEN_PARENTHESIS as i64,
            ),
            c(
                "MUMBLE_KC_CLOSE_PARENTHESIS",
                KeyCode::CLOSE_PARENTHESIS as i64,
            ),
            c("MUMBLE_KC_ASTERISK", KeyCode::ASTERISK as i64),
            c("MUMBLE_KC_PLUS", KeyCode::PLUS as i64),
            c("MUMBLE_KC_COMMA", KeyCode::COMMA as i64),
            c("MUMBLE_KC_MINUS", KeyCode::MINUS as i64),
            c("MUMBLE_KC_PERIOD", KeyCode::PERIOD as i64),
            c("MUMBLE_KC_SLASH", KeyCode::SLASH as i64),
            c("MUMBLE_KC_0", KeyCode::KC_0 as i64),
            c("MUMBLE_KC_1", KeyCode::KC_1 as i64),
            c("MUMBLE_KC_2", KeyCode::KC_2 as i64),
            c("MUMBLE_KC_3", KeyCode::KC_3 as i64),
            c("MUMBLE_KC_4", KeyCode::KC_4 as i64),
            c("MUMBLE_KC_5", KeyCode::KC_5 as i64),
            c("MUMBLE_KC_6", KeyCode::KC_6 as i64),
            c("MUMBLE_KC_7", KeyCode::KC_7 as i64),
            c("MUMBLE_KC_8", KeyCode::KC_8 as i64),
            c("MUMBLE_KC_9", KeyCode::KC_9 as i64),
            c("MUMBLE_KC_COLON", KeyCode::COLON as i64),
            c("MUMBLE_KC_SEMICOLON", KeyCode::SEMICOLON as i64),
            c("MUMBLE_KC_LESS_THAN", KeyCode::LESS_THAN as i64),
            c("MUMBLE_KC_EQUALS", KeyCode::EQUALS as i64),
            c("MUMBLE_KC_GREATER_THAN", KeyCode::GREATER_THAN as i64),
            c("MUMBLE_KC_QUESTION_MARK", KeyCode::QUESTION_MARK as i64),
            c("MUMBLE_KC_AT_SYMBOL", KeyCode::AT_SYMBOL as i64),
            c("MUMBLE_KC_A", KeyCode::A as i64),
            c("MUMBLE_KC_B", KeyCode::B as i64),
            c("MUMBLE_KC_C", KeyCode::C as i64),
            c("MUMBLE_KC_D", KeyCode::D as i64),
            c("MUMBLE_KC_E", KeyCode::E as i64),
            c("MUMBLE_KC_F", KeyCode::F as i64),
            c("MUMBLE_KC_G", KeyCode::G as i64),
            c("MUMBLE_KC_H", KeyCode::H as i64),
            c("MUMBLE_KC_I", KeyCode::I as i64),
            c("MUMBLE_KC_J", KeyCode::J as i64),
            c("MUMBLE_KC_K", KeyCode::K as i64),
            c("MUMBLE_KC_L", KeyCode::L as i64),
            c("MUMBLE_KC_M", KeyCode::M as i64),
            c("MUMBLE_KC_N", KeyCode::N as i64),
            c("MUMBLE_KC_O", KeyCode::O as i64),
            c("MUMBLE_KC_P", KeyCode::P as i64),
            c("MUMBLE_KC_Q", KeyCode::Q as i64),
            c("MUMBLE_KC_R", KeyCode::R as i64),
            c("MUMBLE_KC_S", KeyCode::S as i64),
            c("MUMBLE_KC_T", KeyCode::T as i64),
            c("MUMBLE_KC_U", KeyCode::U as i64),
            c("MUMBLE_KC_V", KeyCode::V as i64),
            c("MUMBLE_KC_W", KeyCode::W as i64),
            c("MUMBLE_KC_X", KeyCode::X as i64),
            c("MUMBLE_KC_Y", KeyCode::Y as i64),
            c("MUMBLE_KC_Z", KeyCode::Z as i64),
            c("MUMBLE_KC_OPEN_BRACKET", KeyCode::OPEN_BRACKET as i64),
            c("MUMBLE_KC_BACKSLASH", KeyCode::BACKSLASH as i64),
            c("MUMBLE_KC_CLOSE_BRACKET", KeyCode::CLOSE_BRACKET as i64),
            c("MUMBLE_KC_CIRCUMFLEX", KeyCode::CIRCUMFLEX as i64),
            c("MUMBLE_KC_UNDERSCORE", KeyCode::UNDERSCORE as i64),
            c("MUMBLE_KC_GRAVE_AKCENT", KeyCode::GRAVE_AKCENT as i64),
            c("MUMBLE_KC_OPEN_BRACE", KeyCode::OPEN_BRACE as i64),
            c("MUMBLE_KC_VERTICAL_BAR", KeyCode::VERTICAL_BAR as i64),
            c("MUMBLE_KC_CLOSE_BRACE", KeyCode::CLOSE_BRACE as i64),
            c("MUMBLE_KC_TILDE", KeyCode::TILDE as i64),
            c("MUMBLE_KC_DEGREE_SIGN", KeyCode::DEGREE_SIGN as i64),
            c("MUMBLE_KC_F1", KeyCode::F1 as i64),
            c("MUMBLE_KC_F2", KeyCode::F2 as i64),
            c("MUMBLE_KC_F3", KeyCode::F3 as i64),
            c("MUMBLE_KC_F4", KeyCode::F4 as i64),
            c("MUMBLE_KC_F5", KeyCode::F5 as i64),
            c("MUMBLE_KC_F6", KeyCode::F6 as i64),
            c("MUMBLE_KC_F7", KeyCode::F7 as i64),
            c("MUMBLE_KC_F8", KeyCode::F8 as i64),
            c("MUMBLE_KC_F9", KeyCode::F9 as i64),
            c("MUMBLE_KC_F10", KeyCode::F10 as i64),
            c("MUMBLE_KC_F11", KeyCode::F11 as i64),
            c("MUMBLE_KC_F12", KeyCode::F12 as i64),
            c("MUMBLE_KC_F13", KeyCode::F13 as i64),
            c("MUMBLE_KC_F14", KeyCode::F14 as i64),
            c("MUMBLE_KC_F15", KeyCode::F15 as i64),
            c("MUMBLE_KC_F16", KeyCode::F16 as i64),
            c("MUMBLE_KC_F17", KeyCode::F17 as i64),
            c("MUMBLE_KC_F18", KeyCode::F18 as i64),
            c("MUMBLE_KC_F19", KeyCode::F19 as i64),
        ]);
        v
    }

    /// Parameter/return types of all 38 API functions (both table versions)
    /// and every plugin export must match MumblePlugin.h exactly.
    #[test]
    fn mumble_signatures_match_c_header() {
        use crate::c_layout::{c_signatures, compare_signatures, field_type_name};
        use std::any::type_name;
        let Some(c) = c_signatures("ffi_layout.c", &["native"]) else {
            return;
        };
        let mut v: Vec<(String, &'static str)> = Vec::new();
        macro_rules! sig_fields {
            ($ty:ident; $($f:ident),*) => {
                $( v.push((
                    format!("{}.{}", stringify!($ty), stringify!($f)),
                    field_type_name(|t: &$ty| &t.$f),
                )); )*
            };
        }
        macro_rules! api_sigs {
            ($ty:ident) => {
                sig_fields!($ty; freeMemory, getActiveServerConnection, isConnectionSynchronized,
                    getLocalUserID, getUserName, getChannelName, getAllUsers, getAllChannels,
                    getChannelOfUser, getUsersInChannel, getLocalUserTransmissionMode,
                    isUserLocallyMuted, isLocalUserMuted, isLocalUserDeafened, getUserHash,
                    getServerHash, getUserComment, getChannelDescription,
                    requestLocalUserTransmissionMode, requestUserMove,
                    requestMicrophoneActivationOvewrite, requestLocalMute, requestLocalUserMute,
                    requestLocalUserDeaf, requestSetLocalUserComment, findUserByName,
                    findChannelByName, getMumbleSetting_bool, getMumbleSetting_int,
                    getMumbleSetting_double, getMumbleSetting_string, setMumbleSetting_bool,
                    setMumbleSetting_int, setMumbleSetting_double, setMumbleSetting_string,
                    sendData, log, playSample)
            };
        }
        api_sigs!(MumbleAPI_v_1_0_x);
        api_sigs!(MumbleAPI_v_1_2_x);
        macro_rules! exports {
            ($($name:literal => $ty:ty),* $(,)?) => {
                $( v.push((concat!("fn ", $name).to_string(), type_name::<$ty>())); )*
            };
        }
        exports!(
            "mumble_init" => MumbleInitFn,
            "mumble_shutdown" => MumbleShutdownFn,
            "mumble_getName" => MumbleGetNameFn,
            "mumble_getAPIVersion" => MumbleGetApiVersionFn,
            "mumble_registerAPIFunctions" => MumbleRegisterApiFunctionsFn,
            "mumble_releaseResource" => MumbleReleaseResourceFn,
            "mumble_setMumbleInfo" => MumbleSetMumbleInfoFn,
            "mumble_getVersion" => MumbleGetVersionFn,
            "mumble_getAuthor" => MumbleGetAuthorFn,
            "mumble_getDescription" => MumbleGetDescriptionFn,
            "mumble_getFeatures" => MumbleGetFeaturesFn,
            "mumble_deactivateFeatures" => MumbleDeactivateFeaturesFn,
            "mumble_initPositionalData" => MumbleInitPositionalDataFn,
            "mumble_fetchPositionalData" => MumbleFetchPositionalDataFn,
            "mumble_shutdownPositionalData" => MumbleShutdownPositionalDataFn,
            "mumble_getPositionalDataContextPrefix" => MumbleGetPositionalDataContextPrefixFn,
            "mumble_onServerConnected" => MumbleOnServerConnectedFn,
            "mumble_onServerDisconnected" => MumbleOnServerDisconnectedFn,
            "mumble_onServerSynchronized" => MumbleOnServerSynchronizedFn,
            "mumble_onChannelEntered" => MumbleOnChannelEnteredFn,
            "mumble_onChannelExited" => MumbleOnChannelExitedFn,
            "mumble_onUserTalkingStateChanged" => MumbleOnUserTalkingStateChangedFn,
            "mumble_onAudioInput" => MumbleOnAudioInputFn,
            "mumble_onAudioSourceFetched" => MumbleOnAudioSourceFetchedFn,
            "mumble_onAudioOutputAboutToPlay" => MumbleOnAudioOutputAboutToPlayFn,
            "mumble_onReceiveData" => MumbleOnReceiveDataFn,
            "mumble_onUserAdded" => MumbleOnUserAddedFn,
            "mumble_onUserRemoved" => MumbleOnUserRemovedFn,
            "mumble_onChannelAdded" => MumbleOnChannelAddedFn,
            "mumble_onChannelRemoved" => MumbleOnChannelRemovedFn,
            "mumble_onChannelRenamed" => MumbleOnChannelRenamedFn,
            "mumble_onKeyEvent" => MumbleOnKeyEventFn,
            "mumble_hasUpdate" => MumbleHasUpdateFn,
            "mumble_getUpdateDownloadURL" => MumbleGetUpdateDownloadUrlFn,
            "mumble_getPluginFunctionsVersion" => MumbleGetPluginFunctionsVersionFn,
        );
        compare_signatures(&c, &["MumbleAPI_v_1_0_x", "MumbleAPI_v_1_2_x"], &v);
    }

    #[test]
    fn mumble_api_layout_matches_c_header() {
        compare_layout("ffi_layout.c", &["native"], &rust_layout());
        assert_eq!(
            size_of::<MumbleAPI_v_1_2_x>(),
            API_FUNCTION_COUNT * size_of::<usize>()
        );
    }
}

mod swimble_layout {
    use crate::c_layout::{compare_layout_with_strings, Layout};
    use std::mem::{offset_of, size_of};
    use swimble_plugin_sys::*;

    macro_rules! layout {
        ($out:ident; $($ty:ident { $($field:ident),* $(,)? })*) => {
            $(
                $out.push((stringify!($ty).to_string(), size_of::<$ty>()));
                $( $out.push((format!("{}.{}", stringify!($ty), stringify!($field)), offset_of!($ty, $field))); )*
            )*
        };
    }

    fn rust_layout() -> Layout {
        let mut v = Vec::new();
        layout!(v;
            SwimbleStr { ptr, len }
            SwimbleBuf { ptr, len, token }
            SwimbleEvent { struct_size, kind, connection, reserved, id, value, json, data, data_len }
            SwimbleHostV1 { struct_size, abi, host_version, plugin_id, granted_caps, get_service, release, log }
            SwimblePluginV1 { struct_size, abi, requested_caps, user_data, on_host_event, on_detach }
            SwimbleCoreV1 { struct_size, get_info, open_url }
            SwimbleConnectionsV1 { struct_size, get_bound, get_focused, list, title, request_bind, get_user, get_channel }
            SwimbleNetV1 { struct_size, send_plugin_data, rate_budget }
            SwimbleUiV1 { struct_size, set_tree, patch_tree, clear_tree, open_window, close_window }
            SwimbleSettingsV1 { struct_size, register_schema, get, set, get_secret, set_secret }
            SwimblePromptsV1 { struct_size, show, cancel }
            SwimbleNotifyV1 { struct_size, post, withdraw }
            SwimbleStorageV1 { struct_size, kv_get, kv_set, kv_delete, kv_list }
            SwimblePermissionsV1 { struct_size, query, request }
            SwimbleChatV1 { struct_size, send_message, register_command, unregister_command, set_incoming_filter, set_outgoing_filter, resolve_filter, post_card }
            SwimbleServerActionsV1 { struct_size, perform }
            SwimbleShortcutsV1 { struct_size, declare, get_bindings }
            SwimbleTimersV1 { struct_size, start, cancel }
            SwimbleOverlayV1 { struct_size, set_contribution, clear_contribution }
            SwimbleVideoV1 { struct_size, create_surface, push_pixel_buffer, push_i420, update_surface, end_surface }
            SwimbleCaptureSinkV1 { struct_size, user_data, on_video_frame, on_audio, on_ended }
            SwimbleCaptureV1 { struct_size, start, stop, list_devices, declare_capture_active }
            SwimbleAudioV1 { struct_size, create_source, push, destroy_source }
        );
        v
    }

    /// Every integer constant of the header (checked against the C values).
    #[allow(clippy::unnecessary_cast)] // Uniform `as i64` over mixed types.
    fn constants() -> Layout {
        let c = |n: &str, v: i64| (format!("#{n}"), v as usize);
        vec![
            c("SWIMBLE_EXT_ABI_MAJOR", SWIMBLE_EXT_ABI_MAJOR as i64),
            c("SWIMBLE_EXT_ABI_MINOR", SWIMBLE_EXT_ABI_MINOR as i64),
            c("SWIMBLE_EXT_ABI_VERSION", SWIMBLE_EXT_ABI_VERSION as i64),
            c("SWIMBLE_OK", SWIMBLE_OK as i64),
            c("SWIMBLE_UNSUPPORTED", SWIMBLE_UNSUPPORTED as i64),
            c("SWIMBLE_DENIED", SWIMBLE_DENIED as i64),
            c("SWIMBLE_INVALID_ARG", SWIMBLE_INVALID_ARG as i64),
            c("SWIMBLE_DETACHED", SWIMBLE_DETACHED as i64),
            c("SWIMBLE_BUSY", SWIMBLE_BUSY as i64),
            c("SWIMBLE_NOT_FOUND", SWIMBLE_NOT_FOUND as i64),
            c("SWIMBLE_TIMEOUT", SWIMBLE_TIMEOUT as i64),
            c("SWIMBLE_RATE_LIMITED", SWIMBLE_RATE_LIMITED as i64),
            c("SWIMBLE_TOO_LARGE", SWIMBLE_TOO_LARGE as i64),
            c("SWIMBLE_INTERNAL", SWIMBLE_INTERNAL as i64),
            c("SWIMBLE_CAP_UI", SWIMBLE_CAP_UI as i64),
            c("SWIMBLE_CAP_STORAGE", SWIMBLE_CAP_STORAGE as i64),
            c("SWIMBLE_CAP_SECRETS", SWIMBLE_CAP_SECRETS as i64),
            c("SWIMBLE_CAP_NOTIFY", SWIMBLE_CAP_NOTIFY as i64),
            c("SWIMBLE_CAP_PROMPTS", SWIMBLE_CAP_PROMPTS as i64),
            c(
                "SWIMBLE_CAP_NET_PLUGIN_DATA",
                SWIMBLE_CAP_NET_PLUGIN_DATA as i64,
            ),
            c("SWIMBLE_CAP_CHAT_READ", SWIMBLE_CAP_CHAT_READ as i64),
            c("SWIMBLE_CAP_CHAT_WRITE", SWIMBLE_CAP_CHAT_WRITE as i64),
            c("SWIMBLE_CAP_CHAT_FILTER", SWIMBLE_CAP_CHAT_FILTER as i64),
            c(
                "SWIMBLE_CAP_SERVER_ACTIONS",
                SWIMBLE_CAP_SERVER_ACTIONS as i64,
            ),
            c("SWIMBLE_CAP_SHORTCUTS", SWIMBLE_CAP_SHORTCUTS as i64),
            c("SWIMBLE_CAP_OVERLAY", SWIMBLE_CAP_OVERLAY as i64),
            c("SWIMBLE_CAP_VIDEO", SWIMBLE_CAP_VIDEO as i64),
            c(
                "SWIMBLE_CAP_CAPTURE_SCREEN",
                SWIMBLE_CAP_CAPTURE_SCREEN as i64,
            ),
            c(
                "SWIMBLE_CAP_CAPTURE_CAMERA",
                SWIMBLE_CAP_CAPTURE_CAMERA as i64,
            ),
            c(
                "SWIMBLE_CAP_CAPTURE_AUDIO",
                SWIMBLE_CAP_CAPTURE_AUDIO as i64,
            ),
            c("SWIMBLE_CAP_AUDIO_SOURCE", SWIMBLE_CAP_AUDIO_SOURCE as i64),
            c(
                "SWIMBLE_CAP_AUDIO_TRANSMIT",
                SWIMBLE_CAP_AUDIO_TRANSMIT as i64,
            ),
            c(
                "SWIMBLE_CAP_MULTI_CONNECTION",
                SWIMBLE_CAP_MULTI_CONNECTION as i64,
            ),
            c("SWIMBLE_CAP_OPEN_URL", SWIMBLE_CAP_OPEN_URL as i64),
            c("SWIMBLE_CAP_ALL_V1", SWIMBLE_CAP_ALL_V1 as i64),
            c("SWIMBLE_LOG_ERROR", SWIMBLE_LOG_ERROR as i64),
            c("SWIMBLE_LOG_WARN", SWIMBLE_LOG_WARN as i64),
            c("SWIMBLE_LOG_INFO", SWIMBLE_LOG_INFO as i64),
            c("SWIMBLE_LOG_DEBUG", SWIMBLE_LOG_DEBUG as i64),
            c("SWIMBLE_EV_UI", SWIMBLE_EV_UI as i64),
            c("SWIMBLE_EV_PROMPT_RESULT", SWIMBLE_EV_PROMPT_RESULT as i64),
            c(
                "SWIMBLE_EV_SURFACE_VISIBILITY",
                SWIMBLE_EV_SURFACE_VISIBILITY as i64,
            ),
            c(
                "SWIMBLE_EV_FOCUSED_CONNECTION",
                SWIMBLE_EV_FOCUSED_CONNECTION as i64,
            ),
            c(
                "SWIMBLE_EV_BINDING_CHANGED",
                SWIMBLE_EV_BINDING_CHANGED as i64,
            ),
            c(
                "SWIMBLE_EV_CAPTURE_STARTED",
                SWIMBLE_EV_CAPTURE_STARTED as i64,
            ),
            c("SWIMBLE_EV_CAPTURE_ENDED", SWIMBLE_EV_CAPTURE_ENDED as i64),
            c("SWIMBLE_EV_PERMISSION", SWIMBLE_EV_PERMISSION as i64),
            c(
                "SWIMBLE_EV_SETTINGS_CHANGED",
                SWIMBLE_EV_SETTINGS_CHANGED as i64,
            ),
            c("SWIMBLE_EV_TEXT_MESSAGE", SWIMBLE_EV_TEXT_MESSAGE as i64),
            c("SWIMBLE_EV_CHAT_COMMAND", SWIMBLE_EV_CHAT_COMMAND as i64),
            c("SWIMBLE_EV_SHORTCUT", SWIMBLE_EV_SHORTCUT as i64),
            c("SWIMBLE_EV_TIMER", SWIMBLE_EV_TIMER as i64),
            c("SWIMBLE_EV_USER_STATE", SWIMBLE_EV_USER_STATE as i64),
            c("SWIMBLE_EV_CHANNEL_STATE", SWIMBLE_EV_CHANNEL_STATE as i64),
            c("SWIMBLE_EV_TRANSMISSION", SWIMBLE_EV_TRANSMISSION as i64),
            c("SWIMBLE_EV_APP_STATE", SWIMBLE_EV_APP_STATE as i64),
            c(
                "SWIMBLE_EV_CONNECTION_STATE",
                SWIMBLE_EV_CONNECTION_STATE as i64,
            ),
            c(
                "SWIMBLE_EV_SERVER_ACTION_RESULT",
                SWIMBLE_EV_SERVER_ACTION_RESULT as i64,
            ),
            c("SWIMBLE_CONN_CONNECTED", SWIMBLE_CONN_CONNECTED as i64),
            c(
                "SWIMBLE_CONN_SYNCHRONIZED",
                SWIMBLE_CONN_SYNCHRONIZED as i64,
            ),
            c(
                "SWIMBLE_CONN_DISCONNECTED",
                SWIMBLE_CONN_DISCONNECTED as i64,
            ),
            c("SWIMBLE_TEXTF_INCOMING", SWIMBLE_TEXTF_INCOMING as i64),
            c("SWIMBLE_TEXTF_OUTGOING", SWIMBLE_TEXTF_OUTGOING as i64),
            c("SWIMBLE_TEXTF_FILTER", SWIMBLE_TEXTF_FILTER as i64),
            c(
                "SWIMBLE_SERVICE_CORE_VERSION",
                SWIMBLE_SERVICE_CORE_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_CONNECTIONS_VERSION",
                SWIMBLE_SERVICE_CONNECTIONS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_NET_VERSION",
                SWIMBLE_SERVICE_NET_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_UI_VERSION",
                SWIMBLE_SERVICE_UI_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_SETTINGS_VERSION",
                SWIMBLE_SERVICE_SETTINGS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_PROMPTS_VERSION",
                SWIMBLE_SERVICE_PROMPTS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_NOTIFY_VERSION",
                SWIMBLE_SERVICE_NOTIFY_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_STORAGE_VERSION",
                SWIMBLE_SERVICE_STORAGE_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_PERMISSIONS_VERSION",
                SWIMBLE_SERVICE_PERMISSIONS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_CHAT_VERSION",
                SWIMBLE_SERVICE_CHAT_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_SERVER_ACTIONS_VERSION",
                SWIMBLE_SERVICE_SERVER_ACTIONS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_SHORTCUTS_VERSION",
                SWIMBLE_SERVICE_SHORTCUTS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_TIMERS_VERSION",
                SWIMBLE_SERVICE_TIMERS_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_OVERLAY_VERSION",
                SWIMBLE_SERVICE_OVERLAY_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_VIDEO_VERSION",
                SWIMBLE_SERVICE_VIDEO_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_CAPTURE_VERSION",
                SWIMBLE_SERVICE_CAPTURE_VERSION as i64,
            ),
            c(
                "SWIMBLE_SERVICE_AUDIO_VERSION",
                SWIMBLE_SERVICE_AUDIO_VERSION as i64,
            ),
            c("SWIMBLE_PLUGIN_DATA_MAX", SWIMBLE_PLUGIN_DATA_MAX as i64),
            c(
                "SWIMBLE_PLUGIN_DATA_ID_MAX",
                SWIMBLE_PLUGIN_DATA_ID_MAX as i64,
            ),
            c("SWIMBLE_STORAGE_KEY_MAX", SWIMBLE_STORAGE_KEY_MAX as i64),
            c(
                "SWIMBLE_STORAGE_VALUE_MAX",
                SWIMBLE_STORAGE_VALUE_MAX as i64,
            ),
            c("SWIMBLE_FILTER_PASS", SWIMBLE_FILTER_PASS as i64),
            c("SWIMBLE_FILTER_REPLACE", SWIMBLE_FILTER_REPLACE as i64),
            c("SWIMBLE_FILTER_DROP", SWIMBLE_FILTER_DROP as i64),
            c("SWIMBLE_FRAME_KEY", SWIMBLE_FRAME_KEY as i64),
            c("SWIMBLE_FRAME_MIRRORED", SWIMBLE_FRAME_MIRRORED as i64),
        ]
    }

    /// Every string constant of the header.
    fn string_constants() -> Vec<(&'static str, &'static str)> {
        vec![
            ("SWIMBLE_SERVICE_CORE", SWIMBLE_SERVICE_CORE),
            ("SWIMBLE_SERVICE_CONNECTIONS", SWIMBLE_SERVICE_CONNECTIONS),
            ("SWIMBLE_SERVICE_NET", SWIMBLE_SERVICE_NET),
            ("SWIMBLE_SERVICE_UI", SWIMBLE_SERVICE_UI),
            ("SWIMBLE_SERVICE_SETTINGS", SWIMBLE_SERVICE_SETTINGS),
            ("SWIMBLE_SERVICE_PROMPTS", SWIMBLE_SERVICE_PROMPTS),
            ("SWIMBLE_SERVICE_NOTIFY", SWIMBLE_SERVICE_NOTIFY),
            ("SWIMBLE_SERVICE_STORAGE", SWIMBLE_SERVICE_STORAGE),
            ("SWIMBLE_SERVICE_PERMISSIONS", SWIMBLE_SERVICE_PERMISSIONS),
            ("SWIMBLE_SERVICE_CHAT", SWIMBLE_SERVICE_CHAT),
            (
                "SWIMBLE_SERVICE_SERVER_ACTIONS",
                SWIMBLE_SERVICE_SERVER_ACTIONS,
            ),
            ("SWIMBLE_SERVICE_SHORTCUTS", SWIMBLE_SERVICE_SHORTCUTS),
            ("SWIMBLE_SERVICE_TIMERS", SWIMBLE_SERVICE_TIMERS),
            ("SWIMBLE_SERVICE_OVERLAY", SWIMBLE_SERVICE_OVERLAY),
            ("SWIMBLE_SERVICE_VIDEO", SWIMBLE_SERVICE_VIDEO),
            ("SWIMBLE_SERVICE_CAPTURE", SWIMBLE_SERVICE_CAPTURE),
            ("SWIMBLE_SERVICE_AUDIO", SWIMBLE_SERVICE_AUDIO),
        ]
    }

    #[test]
    fn swimble_abi_layout_matches_c_header() {
        let mut expected = rust_layout();
        expected.extend(constants());
        compare_layout_with_strings(
            "swimble_abi_layout.c",
            &["include"],
            &expected,
            &string_constants(),
        );
    }

    macro_rules! signatures {
        ($out:ident; $($ty:ident { $($field:ident),* $(,)? })*) => {
            $( $( $out.push((
                format!("{}.{}", stringify!($ty), stringify!($field)),
                field_type_name(|t: &$ty| &t.$field),
            )); )* )*
        };
    }

    /// Parameter/return types of every function pointer and export must match
    /// the header exactly (sizes alone cannot catch e.g. f32 vs f64).
    #[test]
    fn swimble_signatures_match_c_header() {
        use crate::c_layout::{c_signatures, compare_signatures, field_type_name};
        let Some(c) = c_signatures("swimble_abi_layout.c", &["include"]) else {
            return;
        };
        let mut v: Vec<(String, &'static str)> = Vec::new();
        signatures!(v;
            SwimbleHostV1 { get_service, release, log }
            SwimblePluginV1 { on_host_event, on_detach }
            SwimbleCoreV1 { get_info, open_url }
            SwimbleConnectionsV1 { get_bound, get_focused, list, title, request_bind, get_user, get_channel }
            SwimbleNetV1 { send_plugin_data, rate_budget }
            SwimbleUiV1 { set_tree, patch_tree, clear_tree, open_window, close_window }
            SwimbleSettingsV1 { register_schema, get, set, get_secret, set_secret }
            SwimblePromptsV1 { show, cancel }
            SwimbleNotifyV1 { post, withdraw }
            SwimbleStorageV1 { kv_get, kv_set, kv_delete, kv_list }
            SwimblePermissionsV1 { query, request }
            SwimbleChatV1 { send_message, register_command, unregister_command, set_incoming_filter, set_outgoing_filter, resolve_filter, post_card }
            SwimbleServerActionsV1 { perform }
            SwimbleShortcutsV1 { declare, get_bindings }
            SwimbleTimersV1 { start, cancel }
            SwimbleOverlayV1 { set_contribution, clear_contribution }
            SwimbleVideoV1 { create_surface, push_pixel_buffer, push_i420, update_surface, end_surface }
            SwimbleCaptureSinkV1 { on_video_frame, on_audio, on_ended }
            SwimbleCaptureV1 { start, stop, list_devices, declare_capture_active }
            SwimbleAudioV1 { create_source, push, destroy_source }
        );
        v.push((
            "fn swimble_plugin_abi_version".into(),
            std::any::type_name::<SwimblePluginAbiVersionFn>(),
        ));
        v.push((
            "fn swimble_plugin_attach".into(),
            std::any::type_name::<SwimblePluginAttachFn>(),
        ));
        let structs = [
            "SwimbleHostV1",
            "SwimblePluginV1",
            "SwimbleCoreV1",
            "SwimbleConnectionsV1",
            "SwimbleNetV1",
            "SwimbleUiV1",
            "SwimbleSettingsV1",
            "SwimblePromptsV1",
            "SwimbleNotifyV1",
            "SwimbleStorageV1",
            "SwimblePermissionsV1",
            "SwimbleChatV1",
            "SwimbleServerActionsV1",
            "SwimbleShortcutsV1",
            "SwimbleTimersV1",
            "SwimbleOverlayV1",
            "SwimbleVideoV1",
            "SwimbleCaptureSinkV1",
            "SwimbleCaptureV1",
            "SwimbleAudioV1",
        ];
        compare_signatures(&c, &structs, &v);
    }

    #[test]
    fn header_idioms_compile_as_c_and_cxx() {
        use crate::c_layout::compile_check;
        let fx = "swimble_header_usage.c";
        compile_check(
            fx,
            &["include"],
            false,
            &["-x", "c", "-std=c11", "-pedantic"],
        );
        compile_check(fx, &["include"], false, &["-x", "c", "-std=gnu11"]);
        compile_check(
            fx,
            &["include"],
            true,
            &["-x", "c++", "-std=c++17", "-pedantic"],
        );
    }

    #[test]
    fn capability_names_roundtrip() {
        let caps = SWIMBLE_CAP_UI | SWIMBLE_CAP_VIDEO | SWIMBLE_CAP_OPEN_URL;
        let names = caps_to_names(caps);
        assert_eq!(names, vec!["ui", "video", "open_url"]);
        assert_eq!(names_to_caps(&names), caps);
        assert_eq!(names_to_caps(&["bogus"]), 0);
        let all: u64 = CAPABILITY_NAMES.iter().map(|(b, _)| b).sum();
        assert_eq!(all, SWIMBLE_CAP_ALL_V1);
    }

    #[test]
    fn swimble_str_views() {
        let s = SwimbleStr::new("héllo");
        assert_eq!(unsafe { s.as_str() }, Some("héllo"));
        assert_eq!(unsafe { SwimbleStr::EMPTY.as_str() }, Some(""));
        let bad = SwimbleStr {
            ptr: std::ptr::null(),
            len: 3,
        };
        assert!(unsafe { bad.as_bytes() }.is_none());
    }
}
