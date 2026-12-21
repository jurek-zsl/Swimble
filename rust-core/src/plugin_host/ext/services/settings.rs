//! `swimble.settings` — Schema-driven plugin settings and Keychain secrets.
//!
//! # Contract
//! * Values persist in `<data_dir>/settings.json` (a flat JSON object
//!   `{key: value}`) per plugin, written atomically on every `set`.
//! * `register_schema` validates the schema (`{"v":1,"fields":[...]}`, unique
//!   non-empty keys ≤ 128 B, known types, `choice` with non-empty `options`,
//!   type-correct `default`, ≤ [`MAX_SCHEMA_BYTES`]) and forwards it to Swift
//!   (`PluginUiDelegate::settings_schema_changed`) for the native settings
//!   page. The schema is kept in memory for the process lifetime (plugins
//!   register it on every enable). No capability needed.
//! * `get` returns the stored value or the schema default (`null` when the
//!   field has none); `SWIMBLE_NOT_FOUND` for keys not in the schema once a
//!   schema exists (and for `secret` fields), or for never-set keys without a
//!   schema. `set` validates against the schema when one exists: unknown key
//!   → `SWIMBLE_NOT_FOUND`; wrong type / out of `min`..`max` / not one of the
//!   choice `options` / `secret` field → `SWIMBLE_INVALID_ARG`; values over
//!   [`MAX_VALUE_BYTES`] or a file over [`MAX_FILE_BYTES`] →
//!   `SWIMBLE_TOO_LARGE`. Values set by the plugin do not produce
//!   `SETTINGS_CHANGED`.
//! * Secrets (`SWIMBLE_CAP_SECRETS`) go through `PluginUiDelegate::keychain_get/
//!   keychain_set` with service `"Swimble Plugin <plugin_key>"` and the key as
//!   account; documented as **not isolated** between plugins. Values are UTF-8
//!   ≤ [`MAX_SECRET_BYTES`]; an empty value deletes. Without a delegate
//!   `SWIMBLE_UNSUPPORTED`.
//! * User edits from Swift: Swift **never writes `settings.json` itself**
//!   (a direct write would race with plugin `set`s, which rewrite the file
//!   from the cached map, and would bypass schema validation). It reads the
//!   values with [`values_json`] and applies each edit with [`user_set`]
//!   (validates, persists, delivers `SWIMBLE_EV_SETTINGS_CHANGED`
//!   `{"keys":[...]}`), exposed as `PluginManagerFfi::settings_values` /
//!   `settings_user_set`. [`settings_changed`] only drops the cache (the
//!   file is re-read on next use) and notifies the plugin.
//! * Locking: one lock per plugin; disk I/O never holds a process-wide lock.

use super::core::{plugin_data_dir, post_event, str_arg, write_atomic};
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::{ffi_status, ffi_status_buf, ffi_status_cap, write_buf, OwnedEvent};
use crate::plugin_host::{manager, HostError};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_SETTINGS;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_SETTINGS_VERSION;
/// Largest accepted schema document.
pub const MAX_SCHEMA_BYTES: usize = 64 * 1024;
/// Largest single value (serialized JSON).
pub const MAX_VALUE_BYTES: usize = 64 * 1024;
/// Largest `settings.json`.
pub const MAX_FILE_BYTES: usize = 1024 * 1024;
/// Largest secret.
pub const MAX_SECRET_BYTES: usize = 64 * 1024;
/// Longest setting/secret key.
pub const MAX_KEY_BYTES: usize = 128;
/// Most fields in a schema.
pub const MAX_FIELDS: usize = 256;

static VTABLE: SwimbleSettingsV1 = SwimbleSettingsV1 {
    struct_size: struct_size_of::<SwimbleSettingsV1>(),
    register_schema: Some(st_register_schema),
    get: Some(st_get),
    set: Some(st_set),
    get_secret: Some(st_get_secret),
    set_secret: Some(st_set_secret),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleSettingsV1> {
    Some(&VTABLE)
}

// ---------------------------------------------------------------------------
// Schema
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum FieldType {
    Bool,
    Int,
    Double,
    String,
    Choice(Vec<Value>),
    Secret,
}

#[derive(Clone, Debug, PartialEq)]
struct Field {
    ty: FieldType,
    default: Option<Value>,
    min: Option<f64>,
    max: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Schema {
    fields: HashMap<String, Field>,
}

fn invalid(m: impl Into<String>) -> HostError {
    HostError::InvalidArgument(m.into())
}

fn check_value(f: &Field, v: &Value) -> Result<(), HostError> {
    let in_range = |x: f64| f.min.is_none_or(|m| x >= m) && f.max.is_none_or(|m| x <= m);
    let ok = match &f.ty {
        FieldType::Bool => v.is_boolean(),
        FieldType::Int => v.as_i64().is_some_and(|i| in_range(i as f64)),
        FieldType::Double => v.as_f64().is_some_and(in_range),
        FieldType::String => v.is_string(),
        FieldType::Choice(opts) => opts.contains(v),
        FieldType::Secret => false,
    };
    if ok {
        Ok(())
    } else {
        Err(invalid("value does not match the schema"))
    }
}

fn parse_schema(json: &str) -> Result<Schema, HostError> {
    if json.len() > MAX_SCHEMA_BYTES {
        return Err(HostError::TooLarge);
    }
    let v: Value = serde_json::from_str(json).map_err(|e| invalid(e.to_string()))?;
    let obj = v
        .as_object()
        .ok_or_else(|| invalid("schema must be an object"))?;
    if obj.get("v").and_then(Value::as_u64) != Some(1) {
        return Err(invalid("schema needs \"v\":1"));
    }
    let fields = obj
        .get("fields")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("schema needs a \"fields\" array"))?;
    if fields.len() > MAX_FIELDS {
        return Err(HostError::TooLarge);
    }
    let mut out = Schema::default();
    for f in fields {
        let f = f
            .as_object()
            .ok_or_else(|| invalid("field must be an object"))?;
        let key = f
            .get("key")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty() && k.len() <= MAX_KEY_BYTES)
            .ok_or_else(|| invalid("field needs a non-empty \"key\""))?;
        let num = |name: &str| -> Result<Option<f64>, HostError> {
            match f.get(name) {
                None | Some(Value::Null) => Ok(None),
                Some(v) => v
                    .as_f64()
                    .map(Some)
                    .ok_or_else(|| invalid(format!("\"{name}\" must be a number"))),
            }
        };
        let ty = match f.get("type").and_then(Value::as_str) {
            Some("bool") => FieldType::Bool,
            Some("int") => FieldType::Int,
            Some("double") => FieldType::Double,
            Some("string") => FieldType::String,
            Some("secret") => FieldType::Secret,
            Some("choice") => {
                let opts = f
                    .get("options")
                    .and_then(Value::as_array)
                    .filter(|o| !o.is_empty())
                    .ok_or_else(|| invalid("choice needs non-empty \"options\""))?;
                // Options are plain values or {"value","label"} objects.
                FieldType::Choice(
                    opts.iter()
                        .map(|o| match o.as_object().and_then(|m| m.get("value")) {
                            Some(v) => v.clone(),
                            None => o.clone(),
                        })
                        .collect(),
                )
            }
            _ => return Err(invalid(format!("field {key}: unknown type"))),
        };
        let field = Field {
            ty,
            default: f.get("default").filter(|d| !d.is_null()).cloned(),
            min: num("min")?,
            max: num("max")?,
        };
        if let (Some(lo), Some(hi)) = (field.min, field.max) {
            if lo > hi {
                return Err(invalid(format!("field {key}: min > max")));
            }
        }
        if let Some(d) = &field.default {
            if field.ty == FieldType::Secret {
                return Err(invalid(format!("field {key}: secrets have no default")));
            }
            check_value(&field, d).map_err(|_| invalid(format!("field {key}: bad default")))?;
        }
        if out.fields.insert(key.to_string(), field).is_some() {
            return Err(invalid(format!("duplicate key {key}")));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Per-plugin state
// ---------------------------------------------------------------------------

#[derive(Default)]
struct State {
    schema: Option<Schema>,
    /// Loaded `settings.json`, `None` until read (or after invalidation).
    values: Option<Map<String, Value>>,
}

/// Global map of per-plugin states. The global lock is only held to look up
/// or insert a plugin's `Arc`; file I/O happens under the per-plugin lock so
/// one plugin's fsync never stalls another plugin (or Swift).
fn states() -> &'static Mutex<HashMap<String, Arc<Mutex<State>>>> {
    static S: OnceLock<Mutex<HashMap<String, Arc<Mutex<State>>>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn state_of(plugin_key: &str) -> Arc<Mutex<State>> {
    Arc::clone(states().lock().entry(plugin_key.to_string()).or_default())
}

fn settings_path(plugin_key: &str) -> Result<std::path::PathBuf, HostError> {
    Ok(plugin_data_dir(plugin_key)?.join("settings.json"))
}

fn load_values(plugin_key: &str) -> Result<Map<String, Value>, HostError> {
    let path = settings_path(plugin_key)?;
    match std::fs::read(&path) {
        Ok(b) => Ok(serde_json::from_slice::<Value>(&b)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(HostError::Io(format!("{}: {e}", path.display()))),
    }
}

fn with_state<R>(
    plugin_key: &str,
    f: impl FnOnce(&mut State, &mut Map<String, Value>) -> Result<R, HostError>,
) -> Result<R, HostError> {
    let state = state_of(plugin_key);
    let mut guard = state.lock();
    let st = &mut *guard;
    if st.values.is_none() {
        st.values = Some(load_values(plugin_key)?);
    }
    let mut values = st.values.take().unwrap_or_default();
    let r = f(st, &mut values);
    st.values = Some(values);
    r
}

/// Validate and register a schema; returns the normalized JSON sent to Swift.
pub fn register_schema(plugin_key: &str, json: &str) -> Result<String, HostError> {
    let schema = parse_schema(json)?;
    state_of(plugin_key).lock().schema = Some(schema);
    Ok(json.to_string())
}

/// Current value of `key` (stored or schema default).
pub fn get_value(plugin_key: &str, key: &str) -> Result<Value, HostError> {
    with_state(plugin_key, |st, values| {
        let field = match &st.schema {
            Some(s) => match s.fields.get(key) {
                Some(f) if f.ty != FieldType::Secret => Some(f),
                _ => return Err(HostError::NotFound(key.to_string())),
            },
            None => None,
        };
        if let Some(v) = values.get(key) {
            return Ok(v.clone());
        }
        match field {
            Some(f) => Ok(f.default.clone().unwrap_or(Value::Null)),
            None => Err(HostError::NotFound(key.to_string())),
        }
    })
}

/// Validate, store and persist `key = value`.
pub fn set_value(plugin_key: &str, key: &str, value: Value) -> Result<(), HostError> {
    if key.is_empty() || key.len() > MAX_KEY_BYTES {
        return Err(invalid("key length"));
    }
    if value.to_string().len() > MAX_VALUE_BYTES {
        return Err(HostError::TooLarge);
    }
    with_state(plugin_key, |st, values| {
        if let Some(s) = &st.schema {
            let f = s
                .fields
                .get(key)
                .ok_or_else(|| HostError::NotFound(key.to_string()))?;
            check_value(f, &value)?;
        }
        let mut next = values.clone();
        next.insert(key.to_string(), value);
        let text = Value::Object(next.clone()).to_string();
        if text.len() > MAX_FILE_BYTES {
            return Err(HostError::TooLarge);
        }
        write_atomic(&settings_path(plugin_key)?, text.as_bytes())?;
        *values = next;
        Ok(())
    })
}

/// Swift-side edit: validate, persist and notify the plugin.
pub fn user_set(plugin_key: &str, key: &str, value_json: &str) -> Result<(), HostError> {
    let v: Value = serde_json::from_str(value_json).map_err(|e| invalid(e.to_string()))?;
    set_value(plugin_key, key, v)?;
    notify(plugin_key, vec![key.to_string()])
}

/// JSON object of all stored values (for Swift's settings page).
pub fn values_json(plugin_key: &str) -> Result<String, HostError> {
    with_state(plugin_key, |_, values| {
        Ok(Value::Object(values.clone()).to_string())
    })
}

/// The `SWIMBLE_EV_SETTINGS_CHANGED` event for `keys`.
pub fn settings_changed_event(keys: &[String]) -> OwnedEvent {
    OwnedEvent::new(
        SWIMBLE_EV_SETTINGS_CHANGED,
        -1,
        0,
        0,
        serde_json::json!({ "keys": keys }).to_string(),
    )
}

fn notify(plugin_key: &str, keys: Vec<String>) -> Result<(), HostError> {
    let Some(p) = manager().plugin_by_key(plugin_key) else {
        return Ok(());
    };
    if p.attachment().is_none() {
        return Ok(());
    }
    post_event(p.id, settings_changed_event(&keys))
}

/// Tell the plugin `keys` changed: drop the cached values (re-read from
/// `settings.json` on next use) and deliver `SWIMBLE_EV_SETTINGS_CHANGED`.
/// Swift edits go through [`user_set`], which already notifies.
pub fn settings_changed(plugin_key: &str, keys: Vec<String>) -> Result<(), HostError> {
    let state = states().lock().get(plugin_key).cloned();
    if let Some(state) = state {
        state.lock().values = None;
    }
    notify(plugin_key, keys)
}

fn keychain_service(plugin_key: &str) -> String {
    format!("Swimble Plugin {plugin_key}")
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

unsafe fn key_arg<'a>(key: SwimbleStr) -> Result<&'a str, i32> {
    if key.len == 0 || key.len > MAX_KEY_BYTES {
        return Err(SWIMBLE_INVALID_ARG);
    }
    // SAFETY: valid for the call per the ABI; the borrow does not escape
    // the entry point that received it.
    unsafe { str_arg(key) }
}

unsafe extern "C" fn st_register_schema(host: HostPtr, json: SwimbleStr) -> swimble_status_t {
    ffi_status(host, |inst| {
        if json.len > MAX_SCHEMA_BYTES {
            return SWIMBLE_TOO_LARGE;
        }
        let json = match str_arg(json) {
            Ok(j) => j,
            Err(e) => return e,
        };
        match register_schema(&inst.plugin_key, json) {
            Ok(normalized) => {
                if let Some(d) = manager().delegate() {
                    d.settings_schema_changed(inst.plugin_key.clone(), normalized);
                }
                SWIMBLE_OK
            }
            Err(e) => e.to_swimble(),
        }
    })
}

unsafe extern "C" fn st_get(
    host: HostPtr,
    key: SwimbleStr,
    out: *mut SwimbleBuf,
) -> swimble_status_t {
    ffi_status_buf(host, 0, out, |inst, out| {
        let key = match key_arg(key) {
            Ok(k) => k,
            Err(e) => return e,
        };
        match get_value(&inst.plugin_key, key) {
            Ok(v) => write_buf(out, v.to_string().as_bytes()),
            Err(e) => e.to_swimble(),
        }
    })
}

unsafe extern "C" fn st_set(
    host: HostPtr,
    key: SwimbleStr,
    json_value: SwimbleStr,
) -> swimble_status_t {
    ffi_status(host, |inst| {
        let key = match key_arg(key) {
            Ok(k) => k,
            Err(e) => return e,
        };
        if json_value.len > MAX_VALUE_BYTES {
            return SWIMBLE_TOO_LARGE;
        }
        let Ok(text) = str_arg(json_value) else {
            return SWIMBLE_INVALID_ARG;
        };
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            return SWIMBLE_INVALID_ARG;
        };
        match set_value(&inst.plugin_key, key, v) {
            Ok(()) => SWIMBLE_OK,
            Err(e) => e.to_swimble(),
        }
    })
}

unsafe extern "C" fn st_get_secret(
    host: HostPtr,
    key: SwimbleStr,
    out: *mut SwimbleBuf,
) -> swimble_status_t {
    ffi_status_buf(host, SWIMBLE_CAP_SECRETS, out, |inst, out| {
        let key = match key_arg(key) {
            Ok(k) => k,
            Err(e) => return e,
        };
        let Some(d) = manager().delegate() else {
            return SWIMBLE_UNSUPPORTED;
        };
        match d.keychain_get(keychain_service(&inst.plugin_key), key.to_string()) {
            Some(v) => write_buf(out, v.as_bytes()),
            None => SWIMBLE_NOT_FOUND,
        }
    })
}

unsafe extern "C" fn st_set_secret(
    host: HostPtr,
    key: SwimbleStr,
    value: SwimbleStr,
) -> swimble_status_t {
    ffi_status_cap(host, SWIMBLE_CAP_SECRETS, |inst| {
        let key = match key_arg(key) {
            Ok(k) => k,
            Err(e) => return e,
        };
        if value.len > MAX_SECRET_BYTES {
            return SWIMBLE_TOO_LARGE;
        }
        let Ok(value) = str_arg(value) else {
            return SWIMBLE_INVALID_ARG;
        };
        let Some(d) = manager().delegate() else {
            return SWIMBLE_UNSUPPORTED;
        };
        let v = (!value.is_empty()).then(|| value.to_string());
        if d.keychain_set(keychain_service(&inst.plugin_key), key.to_string(), v) {
            SWIMBLE_OK
        } else {
            SWIMBLE_INTERNAL
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::dispatcher::plugin_main;
    use crate::plugin_host::ext::new_instance;
    use crate::plugin_host::ext::services::core::tests::{buf_string, test_root};
    use crate::plugin_host::ids::PluginId;
    use crate::plugin_host::testing::{self, RecordingDelegate};

    const SCHEMA: &str = r#"{"v":1,"fields":[
        {"key":"enabled","type":"bool","label":"On","default":true},
        {"key":"count","type":"int","min":1,"max":10,"default":3},
        {"key":"gain","type":"double","min":0.0,"max":2.0},
        {"key":"name","type":"string"},
        {"key":"mode","type":"choice","options":[{"value":"a","label":"A"},"b"],"default":"a"},
        {"key":"token","type":"secret"}
    ]}"#;

    #[test]
    fn schema_validation() {
        assert!(parse_schema(SCHEMA).is_ok());
        for bad in [
            "",
            "[]",
            r#"{"fields":[]}"#,
            r#"{"v":2,"fields":[]}"#,
            r#"{"v":1}"#,
            r#"{"v":1,"fields":[{"type":"bool"}]}"#,
            r#"{"v":1,"fields":[{"key":"","type":"bool"}]}"#,
            r#"{"v":1,"fields":[{"key":"a","type":"color"}]}"#,
            r#"{"v":1,"fields":[{"key":"a","type":"choice"}]}"#,
            r#"{"v":1,"fields":[{"key":"a","type":"choice","options":[]}]}"#,
            r#"{"v":1,"fields":[{"key":"a","type":"bool","default":1}]}"#,
            r#"{"v":1,"fields":[{"key":"a","type":"int","min":5,"max":1}]}"#,
            r#"{"v":1,"fields":[{"key":"a","type":"int","max":3,"default":4}]}"#,
            r#"{"v":1,"fields":[{"key":"a","type":"int","min":"x"}]}"#,
            r#"{"v":1,"fields":[{"key":"a","type":"bool"},{"key":"a","type":"int"}]}"#,
            r#"{"v":1,"fields":[{"key":"a","type":"secret","default":"x"}]}"#,
        ] {
            assert!(parse_schema(bad).is_err(), "{bad}");
        }
        let big = format!(
            r#"{{"v":1,"fields":[],"pad":"{}"}}"#,
            "x".repeat(MAX_SCHEMA_BYTES)
        );
        assert_eq!(parse_schema(&big), Err(HostError::TooLarge));
    }

    #[test]
    fn get_set_through_vtable() {
        let root = test_root();
        let inst = new_instance(PluginId(9500), "set-rt", 0);
        let h = inst.as_host_ptr();
        let vt = vtable().unwrap();
        let (reg, get, set) = (
            vt.register_schema.unwrap(),
            vt.get.unwrap(),
            vt.set.unwrap(),
        );
        let mut b = SwimbleBuf::ZERO;
        let s = SwimbleStr::new;
        // Without a schema: free-form values.
        assert_eq!(unsafe { get(h, s("free"), &mut b) }, SWIMBLE_NOT_FOUND);
        assert_eq!(
            unsafe { set(h, s("free"), s(r#"{"x":[1,2]}"#)) },
            SWIMBLE_OK
        );
        assert_eq!(unsafe { get(h, s("free"), &mut b) }, SWIMBLE_OK);
        assert_eq!(buf_string(&mut b), r#"{"x":[1,2]}"#);
        assert_eq!(
            unsafe { set(h, s("free"), s("{not json")) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(unsafe { set(h, s(""), s("1")) }, SWIMBLE_INVALID_ARG);

        assert_eq!(unsafe { reg(h, s("{")) }, SWIMBLE_INVALID_ARG);
        assert_eq!(unsafe { reg(h, s(SCHEMA)) }, SWIMBLE_OK);
        assert_eq!(unsafe { get(h, s("count"), &mut b) }, SWIMBLE_OK);
        assert_eq!(buf_string(&mut b), "3");
        assert_eq!(unsafe { get(h, s("gain"), &mut b) }, SWIMBLE_OK);
        assert_eq!(buf_string(&mut b), "null");
        assert_eq!(unsafe { get(h, s("free"), &mut b) }, SWIMBLE_NOT_FOUND);
        assert_eq!(unsafe { get(h, s("token"), &mut b) }, SWIMBLE_NOT_FOUND);

        assert_eq!(unsafe { set(h, s("count"), s("7")) }, SWIMBLE_OK);
        assert_eq!(unsafe { set(h, s("count"), s("11")) }, SWIMBLE_INVALID_ARG);
        assert_eq!(unsafe { set(h, s("count"), s("2.5")) }, SWIMBLE_INVALID_ARG);
        assert_eq!(unsafe { set(h, s("gain"), s("1.5")) }, SWIMBLE_OK);
        assert_eq!(unsafe { set(h, s("gain"), s("-1")) }, SWIMBLE_INVALID_ARG);
        assert_eq!(
            unsafe { set(h, s("enabled"), s("\"yes\"")) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(unsafe { set(h, s("mode"), s("\"b\"")) }, SWIMBLE_OK);
        assert_eq!(
            unsafe { set(h, s("mode"), s("\"c\"")) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(unsafe { set(h, s("name"), s("\"Zoe\"")) }, SWIMBLE_OK);
        assert_eq!(
            unsafe { set(h, s("token"), s("\"x\"")) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(unsafe { set(h, s("nope"), s("1")) }, SWIMBLE_NOT_FOUND);
        let big = format!("\"{}\"", "x".repeat(MAX_VALUE_BYTES));
        assert_eq!(unsafe { set(h, s("name"), s(&big)) }, SWIMBLE_TOO_LARGE);
        assert_eq!(unsafe { get(h, s("count"), &mut b) }, SWIMBLE_OK);
        assert_eq!(buf_string(&mut b), "7");

        // Persisted.
        let file = std::fs::read_to_string(root.join("set-rt").join("settings.json")).unwrap();
        let v: Value = serde_json::from_str(&file).unwrap();
        assert_eq!(v["count"], 7);
        assert_eq!(v["mode"], "b");

        // The file changed on disk (e.g. a reset) → settings_changed reloads.
        std::fs::write(
            root.join("set-rt").join("settings.json"),
            r#"{"count":9,"mode":"a"}"#,
        )
        .unwrap();
        settings_changed("set-rt", vec!["count".into()]).unwrap();
        assert_eq!(get_value("set-rt", "count").unwrap(), 9);
        assert_eq!(get_value("set-rt", "name").unwrap(), Value::Null);
        assert!(values_json("set-rt").unwrap().contains("\"count\":9"));
        user_set("set-rt", "count", "4").unwrap();
        assert!(user_set("set-rt", "count", "40").is_err());
        assert_eq!(get_value("set-rt", "count").unwrap(), 4);
    }

    #[test]
    fn plugins_do_not_serialize_on_each_other() {
        test_root();
        set_value("set-lock-a", "k", Value::from(1)).unwrap();
        // Hold plugin A's lock (as a long fsync would) ...
        let state_a = state_of("set-lock-a");
        let guard = state_a.lock();
        // ... plugin B's get/set/register still complete.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let r = set_value("set-lock-b", "k", Value::from(2))
                .and_then(|_| get_value("set-lock-b", "k"))
                .and_then(|v| register_schema("set-lock-b", r#"{"v":1,"fields":[]}"#).map(|_| v));
            let _ = tx.send(r);
        });
        let r = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("plugin B blocked behind plugin A's lock");
        assert_eq!(r.unwrap(), Value::from(2));
        drop(guard);
        assert_eq!(get_value("set-lock-a", "k").unwrap(), Value::from(1));
    }

    #[test]
    fn secrets_and_events() {
        test_root();
        let _g = testing::fake_lock();
        let m = manager();
        let prev = m.delegate();
        let d = RecordingDelegate::new();
        m.set_delegate(Some(d.clone()));
        let plugin = m
            .activate(testing::fake_extension_activation(
                "set-sec",
                SWIMBLE_CAP_SECRETS,
            ))
            .unwrap();
        let h = plugin.attachment().unwrap().instance.as_host_ptr();
        let vt = vtable().unwrap();
        let s = SwimbleStr::new;
        let mut b = SwimbleBuf::ZERO;
        let (gs, ss) = (vt.get_secret.unwrap(), vt.set_secret.unwrap());
        assert_eq!(unsafe { gs(h, s("api"), &mut b) }, SWIMBLE_NOT_FOUND);
        assert_eq!(unsafe { ss(h, s("api"), s("hunter2")) }, SWIMBLE_OK);
        assert_eq!(
            d.keychain.lock().get("Swimble Plugin set-sec/api").cloned(),
            Some("hunter2".to_string())
        );
        assert_eq!(unsafe { gs(h, s("api"), &mut b) }, SWIMBLE_OK);
        assert_eq!(buf_string(&mut b), "hunter2");
        assert_eq!(unsafe { ss(h, s("api"), SwimbleStr::EMPTY) }, SWIMBLE_OK);
        assert_eq!(unsafe { gs(h, s("api"), &mut b) }, SWIMBLE_NOT_FOUND);
        assert_eq!(
            unsafe { ss(h, SwimbleStr::EMPTY, s("x")) },
            SWIMBLE_INVALID_ARG
        );
        let big = "x".repeat(MAX_SECRET_BYTES + 1);
        assert_eq!(unsafe { ss(h, s("api"), s(&big)) }, SWIMBLE_TOO_LARGE);

        // Schema registration reaches Swift.
        d.take();
        assert_eq!(
            unsafe { (vt.register_schema.unwrap())(h, s(r#"{"v":1,"fields":[]}"#)) },
            SWIMBLE_OK
        );
        assert_eq!(
            d.take()
                .into_iter()
                .filter(|c| c.starts_with("settings_schema_changed:set-sec:"))
                .count(),
            1
        );

        // User edit → event.
        testing::fake_log_take();
        settings_changed("set-sec", vec!["a".into(), "b".into()]).unwrap();
        plugin_main().call_api(|| ()).unwrap();
        let log = testing::fake_log_take();
        assert!(
            log.contains(&format!(
                "ev:{SWIMBLE_EV_SETTINGS_CHANGED}:-1:0:0:{{\"keys\":[\"a\",\"b\"]}}"
            )),
            "{log:?}"
        );

        m.set_delegate(None);
        assert_eq!(unsafe { gs(h, s("api"), &mut b) }, SWIMBLE_UNSUPPORTED);
        m.set_grants("set-sec", 0).unwrap();
        assert_eq!(unsafe { gs(h, s("api"), &mut b) }, SWIMBLE_DENIED);
        m.set_delegate(prev);
        plugin_main().call_api(|| ()).unwrap();
        m.deactivate(plugin.id).unwrap();
        testing::fake_log_take();
    }
}
