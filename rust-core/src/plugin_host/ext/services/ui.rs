//! `swimble.ui` — Declarative `sui/1` trees in UI slots and plugin windows.
//!
//! # Contract
//! * Every call needs `SWIMBLE_CAP_UI` (the `overlay` slot additionally needs
//!   `SWIMBLE_CAP_OVERLAY`, as through `swimble.overlay`). Slots are parsed
//!   with `ui_tree::UiSlot::parse` (unknown → `SWIMBLE_INVALID_ARG`);
//!   per-connection slots (`hud:`, `inspector:`, `stage:`, `toolbar:`) must
//!   name a connection visible to the plugin for `set_tree`/`patch_tree`
//!   (`SWIMBLE_NOT_FOUND`); `clear_tree` accepts gone connections so plugins
//!   can clean up.
//! * `set_tree` validates with `ui_tree::validate_document`, stores the tree
//!   per (plugin, slot) and forwards the complete JSON to
//!   `PluginUiDelegate::ui_tree_changed(plugin_key, slot, json)`.
//!   `patch_tree` = `validate_patch` + `apply_patch` on the stored tree
//!   (`SWIMBLE_NOT_FOUND` when the slot has no tree), then the same forward.
//!   `clear_tree` forwards an empty string (only when a tree existed; a
//!   missing slot is still `SWIMBLE_OK`). At most [`MAX_SLOTS`] trees per
//!   plugin (`SWIMBLE_BUSY`).
//! * `open_window`/`close_window` → delegate `open_window`/`close_window`.
//!   `open_window` needs a stored `window:<id>` tree (`SWIMBLE_NOT_FOUND`);
//!   options (`{"title","width","height","resizable","floating",
//!   "presentation"}`, empty = `{}`) are type-checked and forwarded
//!   normalized; unknown keys are dropped. `"presentation"` (service
//!   version 2) must be `"window"` (default) or `"stage"` (dockable in the
//!   bound server window, PiP, or popped out — the host decides the mode).
//! * Delegate calls are **posted to plugin-main** while the store lock is
//!   held (posting only enqueues), so Swift always sees updates in exactly the
//!   order they were stored, and no host lock is held while Swift runs.
//! * Swift reports interaction through `PluginManagerFfi::ui_event` →
//!   [`ui_event`] → `SWIMBLE_EV_UI` to the owning plugin on plugin-main
//!   (`{"slot","node","action","value","context"}`, connection = context
//!   `conn` or the slot's connection, else -1).
//! * On detach, [`clear_plugin`] removes every tree of the plugin and also
//!   runs the detach cleanup of the other workstream-F services (chat
//!   commands/filters, prompts, shortcuts), because it is the hook
//!   `PluginManager::deactivate` calls.
//! * [`snapshot`] returns every stored tree of a plugin, so Swift can render
//!   trees pushed before its delegate or view existed
//!   (`PluginManagerFfi::ui_snapshot`). Trees of detached instances (e.g. a
//!   plugin whose `mumble_init` failed) are never reported.
//! * [`clear_plugin`] first *retires* the instance ([`is_retired`]); every
//!   storing call of the workstream-F services (`set_tree`, `patch_tree`,
//!   overlay contributions, `open_window`, shortcut declarations, command
//!   registration, filter enabling, prompts) checks that under its own state
//!   lock and returns `SWIMBLE_DETACHED`, so a plugin thread racing the
//!   disable sequence (between `clear_plugin` and `ext::detach`) cannot leave
//!   state behind that Swift was never told to withdraw.
//! * `ui_event` needs `SWIMBLE_CAP_OVERLAY` for the `overlay` slot and
//!   `SWIMBLE_CAP_UI` for every other slot.

use self::support::{arg_str, notify_swift, post_to_plugin, visible_conn};
use crate::plugin_host::connections::ConnId;
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::ui_tree::{self, UiSlot};
use crate::plugin_host::ext::{ffi_status_cap, HostInstance, OwnedEvent};
use crate::plugin_host::{manager, HostError};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_UI;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_UI_VERSION;
/// Stored trees per plugin.
pub const MAX_SLOTS: usize = 128;
/// Longest `ui_event` JSON accepted from Swift.
pub const MAX_EVENT_JSON: usize = 64 * 1024;

static VTABLE: SwimbleUiV1 = SwimbleUiV1 {
    struct_size: struct_size_of::<SwimbleUiV1>(),
    set_tree: Some(ui_set_tree),
    patch_tree: Some(ui_patch_tree),
    clear_tree: Some(ui_clear_tree),
    open_window: Some(ui_open_window),
    close_window: Some(ui_close_window),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleUiV1> {
    Some(&VTABLE)
}

/// Helpers shared by the workstream-F services (ui, prompts, notify,
/// overlay, shortcuts, chat, server_actions).
pub(crate) mod support {
    use crate::plugin_host::connections::{ConnId, HostConnection};
    use crate::plugin_host::dispatcher::plugin_main;
    use crate::plugin_host::ext::abi::*;
    use crate::plugin_host::ext::{HostInstance, OwnedEvent};
    use crate::plugin_host::ids::PluginId;
    use crate::plugin_host::{manager, PluginUiDelegate};
    use std::collections::VecDeque;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// Borrow a `SwimbleStr` argument as UTF-8 (`SWIMBLE_INVALID_ARG` on NULL
    /// with length or invalid UTF-8).
    ///
    /// # Safety
    /// `s` must point to `len` readable bytes for the duration of the call.
    pub unsafe fn arg_str<'a>(s: SwimbleStr) -> Result<&'a str, i32> {
        s.as_str().ok_or(SWIMBLE_INVALID_ARG)
    }

    /// Call the Swift delegate from plugin-main, in posting order, with no
    /// host lock held. Posting only enqueues, so callers may hold their own
    /// state lock to keep store order and forward order identical.
    pub fn notify_swift(f: impl FnOnce(&dyn PluginUiDelegate) + Send + 'static) {
        let _ = plugin_main().post(move || {
            if let Some(d) = manager().delegate() {
                f(&*d);
            }
        });
    }

    /// Deliver `ev` to plugin `id` on plugin-main (dropped if the plugin is
    /// gone or not attached by then). Returns false if plugin-main stopped.
    pub fn post_to_plugin(id: PluginId, ev: OwnedEvent) -> bool {
        plugin_main()
            .post(move || {
                if let Some(att) = manager().plugin(id).and_then(|p| p.attachment()) {
                    att.deliver(&ev.as_abi());
                }
            })
            .is_ok()
    }

    /// Resolve a raw connection id visible to the plugin of `inst`
    /// (`SWIMBLE_NOT_FOUND` for unknown/invisible connections).
    pub fn visible_conn(
        inst: &HostInstance,
        raw: i32,
    ) -> Result<(ConnId, Arc<dyn HostConnection>), i32> {
        let plugin = manager().plugin(inst.plugin_id).ok_or(SWIMBLE_NOT_FOUND)?;
        manager()
            .resolve_connection(&plugin, raw)
            .map_err(|e| e.to_swimble())
    }

    /// Like [`visible_conn`] but also requires the connection to be
    /// synchronized (`SWIMBLE_BUSY` otherwise).
    pub fn visible_synced_conn(
        inst: &HostInstance,
        raw: i32,
    ) -> Result<(ConnId, Arc<dyn HostConnection>), i32> {
        let plugin = manager().plugin(inst.plugin_id).ok_or(SWIMBLE_NOT_FOUND)?;
        manager()
            .resolve_synced_connection(&plugin, raw)
            .map_err(|e| e.to_swimble())
    }

    /// Optional `"conn"` member of a JSON object: absent/null → `None`; an
    /// integer visible to the plugin → `Some`; otherwise invalid/not found.
    pub fn optional_conn(
        inst: &HostInstance,
        obj: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<Option<i32>, i32> {
        match obj.get("conn") {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(v) => {
                let raw = v
                    .as_i64()
                    .and_then(|n| i32::try_from(n).ok())
                    .ok_or(SWIMBLE_INVALID_ARG)?;
                visible_conn(inst, raw)?;
                Ok(Some(raw))
            }
        }
    }

    /// Sliding-window rate limiter: at most `max` hits per `window`.
    #[derive(Debug)]
    pub struct RateWindow {
        hits: VecDeque<Instant>,
        max: usize,
        window: Duration,
    }

    impl RateWindow {
        pub fn new(max: usize, window: Duration) -> Self {
            Self {
                hits: VecDeque::new(),
                max,
                window,
            }
        }

        fn prune(&mut self, now: Instant) {
            while let Some(&t) = self.hits.front() {
                if now.duration_since(t) >= self.window {
                    self.hits.pop_front();
                } else {
                    break;
                }
            }
        }

        /// Whether one more hit is allowed now (does not record it).
        pub fn allows(&mut self, now: Instant) -> bool {
            self.prune(now);
            self.hits.len() < self.max
        }

        /// Record a hit.
        pub fn hit(&mut self, now: Instant) {
            self.hits.push_back(now);
        }
    }

    /// Optional string member with a byte cap.
    pub fn opt_string(
        obj: &serde_json::Map<String, serde_json::Value>,
        key: &str,
        max: usize,
    ) -> Result<Option<String>, i32> {
        match obj.get(key) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(s)) if s.len() <= max => Ok(Some(s.clone())),
            Some(serde_json::Value::String(_)) => Err(SWIMBLE_TOO_LARGE),
            Some(_) => Err(SWIMBLE_INVALID_ARG),
        }
    }

    /// Optional bool member (absent → `default`).
    pub fn opt_bool(
        obj: &serde_json::Map<String, serde_json::Value>,
        key: &str,
        default: bool,
    ) -> Result<bool, i32> {
        match obj.get(key) {
            None | Some(serde_json::Value::Null) => Ok(default),
            Some(serde_json::Value::Bool(b)) => Ok(*b),
            Some(_) => Err(SWIMBLE_INVALID_ARG),
        }
    }

    /// Parse a JSON object argument (`SWIMBLE_TOO_LARGE` above `max` bytes).
    pub fn parse_object(
        json: &str,
        max: usize,
    ) -> Result<serde_json::Map<String, serde_json::Value>, i32> {
        if json.len() > max {
            return Err(SWIMBLE_TOO_LARGE);
        }
        match serde_json::from_str(json) {
            Ok(serde_json::Value::Object(o)) => Ok(o),
            _ => Err(SWIMBLE_INVALID_ARG),
        }
    }
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

struct PluginTrees {
    owner: &'static HostInstance,
    trees: BTreeMap<String, Value>,
}

fn store() -> &'static Mutex<HashMap<String, PluginTrees>> {
    static S: OnceLock<Mutex<HashMap<String, PluginTrees>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// The entry of `inst` (reset when it belonged to an earlier instance of the
/// same plugin key).
fn entry<'a>(
    map: &'a mut HashMap<String, PluginTrees>,
    inst: &'static HostInstance,
) -> &'a mut PluginTrees {
    let e = map
        .entry(inst.plugin_key.clone())
        .or_insert_with(|| PluginTrees {
            owner: inst,
            trees: BTreeMap::new(),
        });
    if !std::ptr::eq(e.owner, inst) {
        e.owner = inst;
        e.trees.clear();
    }
    e
}

fn retired_set() -> &'static Mutex<HashSet<usize>> {
    static R: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// Whether [`clear_plugin`] already ran for `inst`. Instances are leaked
/// (`&'static`), so their addresses are never reused.
pub(crate) fn is_retired(inst: &HostInstance) -> bool {
    retired_set()
        .lock()
        .contains(&(inst as *const HostInstance as usize))
}

fn retire(inst: &HostInstance) {
    retired_set()
        .lock()
        .insert(inst as *const HostInstance as usize);
}

fn forward_tree(key: &str, slot: &str, json: String) {
    let (key, slot) = (key.to_string(), slot.to_string());
    notify_swift(move |d| d.ui_tree_changed(key, slot, json));
}

/// Store (or with `None` remove) the tree of `slot` for `inst` and forward
/// the change. Used by `swimble.ui` and `swimble.overlay`. Returns
/// `SWIMBLE_BUSY` when the plugin already has [`MAX_SLOTS`] trees.
pub(crate) fn store_tree(
    inst: &'static HostInstance,
    slot: &UiSlot,
    tree: Option<Value>,
) -> swimble_status_t {
    let slot = slot.to_string();
    let mut map = store().lock();
    if is_retired(inst) {
        return SWIMBLE_DETACHED;
    }
    let e = entry(&mut map, inst);
    match tree {
        Some(v) => {
            if !e.trees.contains_key(&slot) && e.trees.len() >= MAX_SLOTS {
                return SWIMBLE_BUSY;
            }
            let json = v.to_string();
            e.trees.insert(slot.clone(), v);
            forward_tree(&inst.plugin_key, &slot, json);
        }
        None => {
            if e.trees.remove(&slot).is_some() {
                forward_tree(&inst.plugin_key, &slot, String::new());
            }
        }
    }
    SWIMBLE_OK
}

/// The stored tree of `slot`, if any.
pub(crate) fn stored_tree(inst: &'static HostInstance, slot: &UiSlot) -> Option<Value> {
    let map = store().lock();
    let e = map.get(&inst.plugin_key)?;
    if !std::ptr::eq(e.owner, inst) {
        return None;
    }
    e.trees.get(&slot.to_string()).cloned()
}

/// Parse a slot argument and check the capabilities and connection rules.
fn slot_arg(inst: &HostInstance, slot: SwimbleStr, need_visible: bool) -> Result<UiSlot, i32> {
    // SAFETY: borrowed argument of the current FFI call.
    let s = unsafe { arg_str(slot) }?;
    let slot = UiSlot::parse(s).ok_or(SWIMBLE_INVALID_ARG)?;
    if slot == UiSlot::Overlay && inst.granted_caps() & SWIMBLE_CAP_OVERLAY == 0 {
        return Err(SWIMBLE_DENIED);
    }
    if need_visible {
        if let Some(c) = slot.connection() {
            visible_conn(inst, c)?;
        }
    }
    Ok(slot)
}

fn status(r: Result<swimble_status_t, i32>) -> swimble_status_t {
    r.unwrap_or_else(|e| e)
}

unsafe extern "C" fn ui_set_tree(host: HostPtr, slot: SwimbleStr, json: SwimbleStr) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_UI, |inst| {
        status((|| {
            let slot = slot_arg(inst, slot, true)?;
            let json = arg_str(json)?;
            let doc = ui_tree::validate_document(json).map_err(|e| e.status())?;
            Ok(store_tree(inst, &slot, Some(doc)))
        })())
    })
}

unsafe extern "C" fn ui_patch_tree(host: HostPtr, slot: SwimbleStr, patch: SwimbleStr) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_UI, |inst| {
        status((|| {
            let slot = slot_arg(inst, slot, true)?;
            let patch = arg_str(patch)?;
            let ops = ui_tree::validate_patch(patch).map_err(|e| e.status())?;
            let key = slot.to_string();
            // Apply under the lock so concurrent patches compose.
            let mut map = store().lock();
            if is_retired(inst) {
                return Err(SWIMBLE_DETACHED);
            }
            let e = entry(&mut map, inst);
            let current = e.trees.get(&key).ok_or(SWIMBLE_NOT_FOUND)?;
            // Size-checked against MAX_TREE_BYTES (TOO_LARGE) inside.
            let (next, json) = ui_tree::apply_patch_json(current, &ops).map_err(|e| e.status())?;
            e.trees.insert(key.clone(), next);
            forward_tree(&inst.plugin_key, &key, json);
            Ok(SWIMBLE_OK)
        })())
    })
}

unsafe extern "C" fn ui_clear_tree(host: HostPtr, slot: SwimbleStr) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_UI, |inst| {
        status((|| {
            let slot = slot_arg(inst, slot, false)?;
            Ok(store_tree(inst, &slot, None))
        })())
    })
}

/// Accepted values of the `open_window` option `"presentation"` (v2).
pub const WINDOW_PRESENTATIONS: &[&str] = &["window", "stage"];

/// Normalize `open_window` options.
fn window_options(json: &str) -> Result<Value, i32> {
    if json.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let obj = support::parse_object(json, 16 * 1024)?;
    let mut out = Map::new();
    if let Some(t) = support::opt_string(&obj, "title", 256)? {
        out.insert("title".into(), Value::String(t));
    }
    for k in ["width", "height"] {
        match obj.get(k) {
            None | Some(Value::Null) => {}
            Some(v) => {
                let n = v.as_f64().ok_or(SWIMBLE_INVALID_ARG)?;
                if !(1.0..=16384.0).contains(&n) {
                    return Err(SWIMBLE_INVALID_ARG);
                }
                out.insert(k.into(), v.clone());
            }
        }
    }
    for k in ["resizable", "floating"] {
        if obj.contains_key(k) && !obj[k].is_null() {
            out.insert(k.into(), Value::Bool(support::opt_bool(&obj, k, false)?));
        }
    }
    // Service version 2: `"presentation": "window" | "stage"`.
    if let Some(p) = support::opt_string(&obj, "presentation", 256)? {
        if !WINDOW_PRESENTATIONS.contains(&p.as_str()) {
            return Err(SWIMBLE_INVALID_ARG);
        }
        out.insert("presentation".into(), Value::String(p));
    }
    Ok(Value::Object(out))
}

unsafe extern "C" fn ui_open_window(host: HostPtr, id: SwimbleStr, options: SwimbleStr) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_UI, |inst| {
        status((|| {
            let id = arg_str(id)?;
            if !ui_tree::is_valid_window_id(id) {
                return Err(SWIMBLE_INVALID_ARG);
            }
            let options = window_options(arg_str(options)?)?;
            // Hold the store lock while posting so the window opens after its
            // tree was forwarded and before any later tree change.
            let map = store().lock();
            if is_retired(inst) {
                return Err(SWIMBLE_DETACHED);
            }
            let has_tree = map
                .get(&inst.plugin_key)
                .filter(|e| std::ptr::eq(e.owner, inst))
                .is_some_and(|e| e.trees.contains_key(&format!("window:{id}")));
            if !has_tree {
                return Err(SWIMBLE_NOT_FOUND);
            }
            let (key, id, json) = (inst.plugin_key.clone(), id.to_string(), options.to_string());
            notify_swift(move |d| d.open_window(key, id, json));
            drop(map);
            Ok(SWIMBLE_OK)
        })())
    })
}

unsafe extern "C" fn ui_close_window(host: HostPtr, id: SwimbleStr) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_UI, |inst| {
        status((|| {
            let id = arg_str(id)?;
            if !ui_tree::is_valid_window_id(id) {
                return Err(SWIMBLE_INVALID_ARG);
            }
            let _order = store().lock();
            let (key, id) = (inst.plugin_key.clone(), id.to_string());
            notify_swift(move |d| d.close_window(key, id));
            Ok(SWIMBLE_OK)
        })())
    })
}

// ---------------------------------------------------------------------------
// Host-side hooks
// ---------------------------------------------------------------------------

/// Build the `SWIMBLE_EV_UI` event for an interaction JSON from Swift.
/// Returns the event or an error describing the malformed input.
pub(crate) fn ui_event_from_json(json: &str) -> Result<(UiSlot, OwnedEvent), HostError> {
    let bad = |m: &str| HostError::InvalidArgument(format!("ui_event: {m}"));
    if json.len() > MAX_EVENT_JSON {
        return Err(HostError::TooLarge);
    }
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(json) else {
        return Err(bad("not a JSON object"));
    };
    let slot_name = obj
        .get("slot")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("missing slot"))?;
    let slot = UiSlot::parse(slot_name).ok_or_else(|| bad("unknown slot"))?;
    let node = obj
        .get("node")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
        .ok_or_else(|| bad("missing node"))?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| bad("missing action"))?;
    let value = obj.get("value").cloned().unwrap_or(Value::Null);
    let context = match obj.get("context") {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(c @ Value::Object(_)) => c.clone(),
        Some(_) => return Err(bad("context must be an object")),
    };
    let conn = match context.get("conn") {
        None | Some(Value::Null) => slot.connection().unwrap_or(ConnId::NONE),
        Some(v) => v
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| bad("context.conn must be an integer"))?,
    };
    let payload = serde_json::json!({
        "slot": slot.to_string(),
        "node": node,
        "action": action,
        "value": value,
        "context": context,
    });
    Ok((
        slot,
        OwnedEvent::new(SWIMBLE_EV_UI, conn, 0, 0, payload.to_string()),
    ))
}

/// Route a UI interaction from Swift to the owning plugin: the plugin must be
/// active and attached with `SWIMBLE_CAP_UI` (`SWIMBLE_CAP_OVERLAY` for the
/// `overlay` slot; `Denied` otherwise), the slot
/// must hold a tree of that plugin (`NotFound`) and the context connection
/// must be visible to it (`ConnectionNotFound`). Delivered on plugin-main.
pub fn ui_event(plugin_key: &str, json: &str) -> Result<(), HostError> {
    let (slot, ev) = ui_event_from_json(json)?;
    let plugin = manager()
        .plugin_by_key(plugin_key)
        .filter(|p| p.state() == crate::plugin_host::PluginState::Active)
        .ok_or_else(|| HostError::NotFound(format!("plugin {plugin_key}")))?;
    let att = plugin
        .attachment()
        .ok_or_else(|| HostError::NotFound(format!("plugin {plugin_key} is not attached")))?;
    let inst = att.instance;
    if inst.is_detached() {
        return Err(HostError::Detached);
    }
    let (cap, what) = if slot == UiSlot::Overlay {
        (SWIMBLE_CAP_OVERLAY, "overlay")
    } else {
        (SWIMBLE_CAP_UI, "ui")
    };
    if inst.granted_caps() & cap == 0 {
        return Err(HostError::Denied(what.into()));
    }
    if stored_tree(inst, &slot).is_none() {
        return Err(HostError::NotFound(format!("no tree in {slot}")));
    }
    if ev.connection != ConnId::NONE && !plugin.admits(ConnId(ev.connection)) {
        return Err(HostError::ConnectionNotFound);
    }
    if post_to_plugin(plugin.id, ev) {
        Ok(())
    } else {
        Err(HostError::Internal("plugin-main stopped".into()))
    }
}

/// Every stored `(slot, json)` of a plugin.
pub fn snapshot(plugin_key: &str) -> Vec<(String, String)> {
    let map = store().lock();
    match map.get(plugin_key) {
        Some(e) if !e.owner.is_detached() => e
            .trees
            .iter()
            .map(|(slot, v)| (slot.clone(), v.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

/// Drop every stored tree of a detached plugin and tell Swift (each slot is
/// forwarded as an empty tree). Also runs the detach cleanup of chat,
/// prompts and shortcuts.
pub fn clear_plugin(instance: &HostInstance) {
    // Retire first: storing calls check this under their own lock, so none
    // can store after the corresponding cleanup below took that lock.
    retire(instance);
    {
        let mut map = store().lock();
        let mine = map
            .get(&instance.plugin_key)
            .is_some_and(|e| std::ptr::eq(e.owner, instance));
        if mine {
            if let Some(e) = map.remove(&instance.plugin_key) {
                for slot in e.trees.keys() {
                    forward_tree(&instance.plugin_key, slot, String::new());
                }
            }
        }
    }
    super::chat::forget_plugin(instance);
    super::prompts::forget_plugin(instance);
    super::shortcuts::forget_plugin(instance);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::connections::HostConnection;
    use crate::plugin_host::dispatcher::plugin_main;
    use crate::plugin_host::ext::new_instance;
    use crate::plugin_host::ids::PluginId;
    use crate::plugin_host::testing::{self, FakeConnection, RecordingDelegate};
    use std::sync::Arc;

    pub(crate) fn flush() {
        plugin_main().call_api(|| ()).unwrap();
    }

    const DOC: &str = r#"{"v":"sui/1","root":{"type":"vstack","id":"root","children":[{"type":"button","id":"b","label":"Go"}]}}"#;

    fn s(x: &str) -> SwimbleStr {
        SwimbleStr::new(x)
    }

    #[test]
    fn rate_window() {
        use std::time::{Duration, Instant};
        let mut w = support::RateWindow::new(2, Duration::from_secs(60));
        let t = Instant::now();
        assert!(w.allows(t));
        w.hit(t);
        w.hit(t);
        assert!(!w.allows(t + Duration::from_secs(59)));
        assert!(w.allows(t + Duration::from_secs(60)));
    }

    #[test]
    fn window_options_are_normalized() {
        assert_eq!(window_options("").unwrap(), serde_json::json!({}));
        let v = window_options(r#"{"title":"T","width":300,"resizable":true,"x":1}"#).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"title":"T","width":300,"resizable":true})
        );
        assert_eq!(window_options("[]"), Err(SWIMBLE_INVALID_ARG));
        assert_eq!(window_options(r#"{"width":0}"#), Err(SWIMBLE_INVALID_ARG));
        assert_eq!(window_options(r#"{"width":"x"}"#), Err(SWIMBLE_INVALID_ARG));
        assert_eq!(
            window_options(r#"{"floating":1}"#),
            Err(SWIMBLE_INVALID_ARG)
        );
        assert_eq!(window_options(r#"{"title":5}"#), Err(SWIMBLE_INVALID_ARG));
        assert_eq!(
            window_options(r#"{"presentation":"stage","width":640}"#).unwrap(),
            serde_json::json!({"presentation":"stage","width":640})
        );
        assert_eq!(
            window_options(r#"{"presentation":"window"}"#).unwrap(),
            serde_json::json!({"presentation":"window"})
        );
        assert_eq!(
            window_options(r#"{"presentation":null}"#).unwrap(),
            serde_json::json!({})
        );
        for bad in [
            r#"{"presentation":"pip"}"#,
            r#"{"presentation":""}"#,
            r#"{"presentation":1}"#,
            r#"{"presentation":"STAGE"}"#,
        ] {
            assert_eq!(window_options(bad), Err(SWIMBLE_INVALID_ARG), "{bad}");
        }
    }

    #[test]
    fn ui_event_json_parsing() {
        let (slot, ev) = ui_event_from_json(
            r#"{"slot":"user_menu","node":"kick","action":"click","context":{"conn":3,"session":17}}"#,
        )
        .unwrap();
        assert_eq!(slot, UiSlot::UserMenu);
        assert_eq!(
            (ev.kind, ev.connection, ev.id, ev.value),
            (SWIMBLE_EV_UI, 3, 0, 0)
        );
        let v: Value = serde_json::from_str(ev.json()).unwrap();
        assert_eq!(v["value"], Value::Null);
        assert_eq!(v["context"]["session"], 17);
        let (_, ev) =
            ui_event_from_json(r#"{"slot":"hud:4","node":"t","action":"change","value":true}"#)
                .unwrap();
        assert_eq!(ev.connection, 4);
        let (_, ev) =
            ui_event_from_json(r#"{"slot":"settings","node":"t","action":"change","value":1}"#)
                .unwrap();
        assert_eq!(ev.connection, -1);
        for bad in [
            "nope",
            "[]",
            r#"{"node":"a","action":"click"}"#,
            r#"{"slot":"bogus","node":"a","action":"click"}"#,
            r#"{"slot":"settings","action":"click"}"#,
            r#"{"slot":"settings","node":"a"}"#,
            r#"{"slot":"settings","node":"a","action":"click","context":5}"#,
            r#"{"slot":"settings","node":"a","action":"click","context":{"conn":"x"}}"#,
        ] {
            assert!(
                matches!(ui_event_from_json(bad), Err(HostError::InvalidArgument(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn caps_and_argument_errors() {
        // Successful calls post delegate notifications: serialize with the
        // tests that install a RecordingDelegate.
        let _g = testing::fake_lock();
        let vt = vtable().unwrap();
        let none = new_instance(PluginId(9600), "ui-nocap", 0);
        assert_eq!(
            unsafe { vt.set_tree.unwrap()(none.as_host_ptr(), s("settings"), s(DOC)) },
            SWIMBLE_DENIED
        );
        let inst = new_instance(PluginId(9601), "ui-args", SWIMBLE_CAP_UI);
        let h = inst.as_host_ptr();
        let set = vt.set_tree.unwrap();
        assert_eq!(unsafe { set(h, s("bogus"), s(DOC)) }, SWIMBLE_INVALID_ARG);
        assert_eq!(unsafe { set(h, s("window:"), s(DOC)) }, SWIMBLE_INVALID_ARG);
        assert_eq!(
            unsafe { set(h, s("settings"), s("{")) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            unsafe { set(h, s("settings"), s(r#"{"v":"sui/2","root":{}}"#)) },
            SWIMBLE_INVALID_ARG
        );
        let huge = format!(
            r#"{{"v":"sui/1","root":{{"type":"text","text":"{}"}}}}"#,
            "x".repeat(ui_tree::MAX_TREE_BYTES)
        );
        assert_eq!(
            unsafe { set(h, s("settings"), s(&huge)) },
            SWIMBLE_TOO_LARGE
        );
        let bad = [0xffu8];
        let bad = SwimbleStr {
            ptr: bad.as_ptr().cast(),
            len: 1,
        };
        assert_eq!(unsafe { set(h, bad, s(DOC)) }, SWIMBLE_INVALID_ARG);
        // Overlay slot needs CAP_OVERLAY too.
        assert_eq!(unsafe { set(h, s("overlay"), s(DOC)) }, SWIMBLE_DENIED);
        // The plugin is not in the manager: per-connection slots are not visible.
        assert_eq!(unsafe { set(h, s("hud:0"), s(DOC)) }, SWIMBLE_NOT_FOUND);
        // Patch without tree.
        let patch = r#"{"v":"sui/1","ops":[{"op":"remove","id":"b"}]}"#;
        assert_eq!(
            unsafe { vt.patch_tree.unwrap()(h, s("status"), s(patch)) },
            SWIMBLE_NOT_FOUND
        );
        // Clearing a missing slot is fine, also for gone connections.
        assert_eq!(
            unsafe { vt.clear_tree.unwrap()(h, s("status")) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { vt.clear_tree.unwrap()(h, s("hud:99")) },
            SWIMBLE_OK
        );
        // Windows.
        assert_eq!(
            unsafe { vt.open_window.unwrap()(h, s("bad id"), s("")) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            unsafe { vt.open_window.unwrap()(h, s("main"), s("")) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { vt.close_window.unwrap()(h, s("bad/id")) },
            SWIMBLE_INVALID_ARG
        );
        // Unknown host pointer.
        let bogus = 0x1234usize as HostPtr;
        assert_eq!(
            unsafe { set(bogus, s("settings"), s(DOC)) },
            SWIMBLE_INVALID_ARG
        );
        clear_plugin(inst);
        flush();
    }

    #[test]
    fn slot_cap() {
        let _g = testing::fake_lock();
        let inst = new_instance(PluginId(9602), "ui-slotcap", SWIMBLE_CAP_UI);
        let h = inst.as_host_ptr();
        let set = vtable().unwrap().set_tree.unwrap();
        for i in 0..MAX_SLOTS {
            let slot = format!("window:w{i}");
            assert_eq!(unsafe { set(h, s(&slot), s(DOC)) }, SWIMBLE_OK);
        }
        assert_eq!(unsafe { set(h, s("settings"), s(DOC)) }, SWIMBLE_BUSY);
        // Replacing an existing slot is still fine.
        assert_eq!(unsafe { set(h, s("window:w0"), s(DOC)) }, SWIMBLE_OK);
        assert_eq!(snapshot("ui-slotcap").len(), MAX_SLOTS);
        clear_plugin(inst);
        assert!(snapshot("ui-slotcap").is_empty());
        flush();
    }

    #[test]
    fn retired_instances_cannot_store() {
        let _g = testing::fake_lock();
        let m = manager();
        let prev = m.delegate();
        let d = RecordingDelegate::new();
        m.set_delegate(Some(d.clone()));
        let caps = SWIMBLE_CAP_UI
            | SWIMBLE_CAP_OVERLAY
            | SWIMBLE_CAP_SHORTCUTS
            | SWIMBLE_CAP_CHAT_FILTER
            | SWIMBLE_CAP_PROMPTS;
        let inst = new_instance(PluginId(9603), "ui-retired", caps);
        let h = inst.as_host_ptr();
        let vt = vtable().unwrap();
        assert_eq!(
            unsafe { vt.set_tree.unwrap()(h, s("window:w"), s(DOC)) },
            SWIMBLE_OK
        );
        // The disable sequence ran clear_plugin, but the instance is not yet
        // marked detached (ext::detach comes later): late calls of a plugin
        // thread must not store anything Swift is never told to withdraw.
        clear_plugin(inst);
        assert!(!inst.is_detached());
        assert!(is_retired(inst));
        assert_eq!(
            unsafe { vt.set_tree.unwrap()(h, s("settings"), s(DOC)) },
            SWIMBLE_DETACHED
        );
        let patch = r#"{"v":"sui/1","ops":[{"op":"remove","id":"b"}]}"#;
        assert_eq!(
            unsafe { vt.patch_tree.unwrap()(h, s("window:w"), s(patch)) },
            SWIMBLE_DETACHED
        );
        assert_eq!(
            unsafe { vt.open_window.unwrap()(h, s("w"), s("")) },
            SWIMBLE_DETACHED
        );
        let ov = super::super::overlay::vtable().unwrap();
        assert_eq!(
            unsafe { ov.set_contribution.unwrap()(h, s(DOC)) },
            SWIMBLE_DETACHED
        );
        let sc = super::super::shortcuts::vtable().unwrap();
        assert_eq!(
            unsafe { sc.declare.unwrap()(h, s(r#"[{"id":"go","label":"Go"}]"#)) },
            SWIMBLE_DETACHED
        );
        let chat = super::super::chat::vtable().unwrap();
        assert_eq!(
            unsafe { chat.register_command.unwrap()(h, s(r#"{"name":"retired"}"#)) },
            SWIMBLE_DETACHED
        );
        assert_eq!(
            unsafe { chat.set_incoming_filter.unwrap()(h, true) },
            SWIMBLE_DETACHED
        );
        // Disabling is harmless.
        assert_eq!(
            unsafe { chat.set_incoming_filter.unwrap()(h, false) },
            SWIMBLE_OK
        );
        let pr = super::super::prompts::vtable().unwrap();
        let mut r = 0u64;
        assert_eq!(
            unsafe {
                pr.show.unwrap()(
                    h,
                    s(r#"{"title":"T","buttons":[{"id":"ok","label":"OK"}]}"#),
                    &mut r,
                )
            },
            SWIMBLE_DETACHED
        );
        assert!(snapshot("ui-retired").is_empty());
        flush();
        let calls = d.take();
        assert_eq!(
            calls.last().map(String::as_str),
            Some("ui_tree_changed:ui-retired:window:w:"),
            "{calls:?}"
        );
        m.set_delegate(prev);
    }

    #[test]
    fn overlay_events_need_only_the_overlay_capability() {
        let _g = testing::fake_lock();
        let m = manager();
        let prev = m.delegate();
        let d = RecordingDelegate::new();
        m.set_delegate(Some(d.clone()));
        let plugin = m
            .activate(testing::fake_extension_activation(
                "ui-ovonly",
                SWIMBLE_CAP_OVERLAY,
            ))
            .unwrap();
        let h = plugin.attachment().unwrap().instance.as_host_ptr();
        flush();
        testing::fake_log_take();
        let ov = super::super::overlay::vtable().unwrap();
        assert_eq!(
            unsafe { ov.set_contribution.unwrap()(h, s(DOC)) },
            SWIMBLE_OK
        );
        ui_event(
            "ui-ovonly",
            r#"{"slot":"overlay","node":"b","action":"click"}"#,
        )
        .unwrap();
        assert_eq!(
            ui_event(
                "ui-ovonly",
                r#"{"slot":"settings","node":"b","action":"click"}"#
            ),
            Err(HostError::Denied("ui".into()))
        );
        flush();
        let log = testing::fake_log_take();
        assert_eq!(log.len(), 1, "{log:?}");
        assert!(log[0].starts_with(&format!("ev:{SWIMBLE_EV_UI}:-1:0:0:")));
        assert!(log[0].contains(r#""slot":"overlay""#), "{log:?}");
        // Without CAP_OVERLAY the overlay slot is denied.
        m.set_grants("ui-ovonly", SWIMBLE_CAP_UI).unwrap();
        flush();
        assert_eq!(
            ui_event(
                "ui-ovonly",
                r#"{"slot":"overlay","node":"b","action":"click"}"#
            ),
            Err(HostError::Denied("overlay".into()))
        );
        m.deactivate(plugin.id).unwrap();
        flush();
        m.set_delegate(prev);
    }

    #[test]
    fn every_slot_set_patch_clear_and_events() {
        let _g = testing::fake_lock();
        let m = manager();
        let prev = m.delegate();
        let d = RecordingDelegate::new();
        m.set_delegate(Some(d.clone()));
        let fake = FakeConnection::new();
        fake.update(|s| s.synchronized = true);
        let conn = fake.clone() as Arc<dyn HostConnection>;
        let c = m.connections.register(&conn, 1);
        m.set_focused_connection(Some(c));
        flush();
        let plugin = m
            .activate(testing::fake_extension_activation(
                "ui-all",
                SWIMBLE_CAP_UI | SWIMBLE_CAP_OVERLAY,
            ))
            .unwrap();
        let inst = plugin.attachment().unwrap().instance;
        let h = inst.as_host_ptr();
        let vt = vtable().unwrap();
        flush();
        d.take();
        testing::fake_log_take();

        let n = c.raw();
        let slots = [
            "settings".to_string(),
            "window:main".into(),
            format!("hud:{n}"),
            "user_menu".into(),
            "channel_menu".into(),
            "app_menu".into(),
            format!("inspector:{n}"),
            format!("stage:{n}"),
            "channel_decoration".into(),
            "user_decoration".into(),
            format!("toolbar:{n}"),
            "menubar".into(),
            "status".into(),
            "overlay".into(),
        ];
        for slot in &slots {
            assert_eq!(
                unsafe { vt.set_tree.unwrap()(h, s(slot), s(DOC)) },
                SWIMBLE_OK,
                "{slot}"
            );
        }
        // Invisible connection.
        assert_eq!(
            unsafe { vt.set_tree.unwrap()(h, s("hud:9999"), s(DOC)) },
            SWIMBLE_NOT_FOUND
        );
        flush();
        let calls = d.take();
        assert_eq!(calls.len(), slots.len());
        let canonical = serde_json::from_str::<Value>(DOC).unwrap().to_string();
        for (call, slot) in calls.iter().zip(&slots) {
            assert_eq!(call, &format!("ui_tree_changed:ui-all:{slot}:{canonical}"));
        }
        let snap = snapshot("ui-all");
        assert_eq!(snap.len(), slots.len());

        // Patch.
        let patch = r#"{"v":"sui/1","ops":[{"op":"update","id":"b","props":{"label":"Stop"}}]}"#;
        assert_eq!(
            unsafe { vt.patch_tree.unwrap()(h, s("settings"), s(patch)) },
            SWIMBLE_OK
        );
        let bad_patch = r#"{"v":"sui/1","ops":[{"op":"remove","id":"nope"}]}"#;
        assert_eq!(
            unsafe { vt.patch_tree.unwrap()(h, s("settings"), s(bad_patch)) },
            SWIMBLE_INVALID_ARG
        );
        flush();
        let calls = d.take();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].contains(r#""label":"Stop""#), "{calls:?}");

        // Windows.
        assert_eq!(
            unsafe { vt.open_window.unwrap()(h, s("main"), s(r#"{"title":"Main","width":400}"#)) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { vt.close_window.unwrap()(h, s("main")) },
            SWIMBLE_OK
        );
        flush();
        assert_eq!(
            d.take(),
            vec![
                r#"open_window:ui-all:main:{"title":"Main","width":400}"#.to_string(),
                "close_window:ui-all:main".to_string()
            ]
        );

        // UI events from Swift.
        ui_event(
            "ui-all",
            &format!(
                r#"{{"slot":"user_menu","node":"b","action":"click","context":{{"conn":{n},"session":5}}}}"#
            ),
        )
        .unwrap();
        ui_event(
            "ui-all",
            r#"{"slot":"settings","node":"b","action":"change","value":0.5}"#,
        )
        .unwrap();
        flush();
        let log = testing::fake_log_take();
        assert_eq!(log.len(), 2, "{log:?}");
        assert!(
            log[0].starts_with(&format!("ev:{SWIMBLE_EV_UI}:{n}:0:0:")),
            "{log:?}"
        );
        assert!(log[0].contains(r#""session":5"#));
        assert!(log[1].starts_with(&format!("ev:{SWIMBLE_EV_UI}:-1:0:0:")));
        assert!(log[1].contains(r#""value":0.5"#));
        assert!(matches!(
            ui_event(
                "nobody",
                r#"{"slot":"settings","node":"b","action":"click"}"#
            ),
            Err(HostError::NotFound(_))
        ));
        assert!(matches!(
            ui_event(
                "ui-all",
                r#"{"slot":"window:other","node":"b","action":"click"}"#
            ),
            Err(HostError::NotFound(_))
        ));
        assert_eq!(
            ui_event(
                "ui-all",
                r#"{"slot":"settings","node":"b","action":"click","context":{"conn":9999}}"#
            ),
            Err(HostError::ConnectionNotFound)
        );

        // Clear.
        assert_eq!(
            unsafe { vt.clear_tree.unwrap()(h, s("status")) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { vt.clear_tree.unwrap()(h, s("status")) },
            SWIMBLE_OK
        );
        flush();
        assert_eq!(d.take(), vec!["ui_tree_changed:ui-all:status:".to_string()]);

        // Revoked capability.
        m.set_grants("ui-all", SWIMBLE_CAP_OVERLAY).unwrap();
        flush();
        assert_eq!(
            unsafe { vt.set_tree.unwrap()(h, s("settings"), s(DOC)) },
            SWIMBLE_DENIED
        );
        assert_eq!(
            ui_event(
                "ui-all",
                r#"{"slot":"settings","node":"b","action":"click"}"#
            ),
            Err(HostError::Denied("ui".into()))
        );

        // Disable: every remaining slot is cleared in Swift.
        d.take();
        m.deactivate(plugin.id).unwrap();
        flush();
        let calls = d.take();
        let cleared = calls
            .iter()
            .filter(|c| c.starts_with("ui_tree_changed:ui-all:") && c.ends_with(':'))
            .count();
        assert_eq!(cleared, slots.len() - 1, "{calls:?}");
        assert!(snapshot("ui-all").is_empty());
        assert_eq!(
            unsafe { vt.set_tree.unwrap()(h, s("settings"), s(DOC)) },
            SWIMBLE_DETACHED
        );
        m.connections.retire(c);
        m.set_focused_connection(None);
        flush();
        m.set_delegate(prev);
    }
}
