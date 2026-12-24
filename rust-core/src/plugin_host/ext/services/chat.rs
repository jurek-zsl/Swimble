//! `swimble.chat` — Chat integration: send, filters, slash commands, cards.
//!
//! # Contract
//! * `send_message` (`SWIMBLE_CAP_CHAT_WRITE`) parses the target JSON into
//!   `connections::TextTarget` (`{"channel":id,"tree":bool}` |
//!   `{"users":[session,..]}` | `{"current":true}`) and calls
//!   `HostConnection::send_text_message`. The connection must be visible
//!   (`SWIMBLE_NOT_FOUND`) and synchronized (`SWIMBLE_BUSY`); named channels
//!   and users must exist (`SWIMBLE_NOT_FOUND`). `html` must be non-empty
//!   (`SWIMBLE_INVALID_ARG`), at most [`MAX_HTML`] bytes and pass the
//!   server's `message_length` / `image_message_length` the way Murmur's
//!   `Server::isTextAllowed` checks them (UTF-16 units; see
//!   [`check_length`]) (`SWIMBLE_TOO_LARGE`).
//! * Filters (`SWIMBLE_CAP_CHAT_FILTER`): when enabled, incoming/outgoing
//!   messages are offered to plugins in enable order as
//!   `SWIMBLE_EV_TEXT_MESSAGE` with `SWIMBLE_TEXTF_FILTER` (id = filter
//!   request, JSON `{"actor","channels":[],"users":[],"trees":[],"html"}` with
//!   the html as rewritten by earlier plugins); each plugin has
//!   [`FILTER_BUDGET`] to `resolve_filter` (default PASS). Plugins only see
//!   messages of connections their binding admits. [`filter_incoming`] /
//!   [`filter_outgoing`] are **asynchronous**: they return immediately with a
//!   `oneshot::Receiver` that resolves to the final outcome (`Replace` when
//!   any plugin changed the html, `Drop` as soon as one drops it, else
//!   `Pass`; without filtering plugins it is already resolved). Callers await
//!   it (`client.rs` inside its reader task, Swift via the uniffi surface)
//!   and never block a tokio worker, the MainActor or plugin-main. The chain
//!   is driven from plugin-main by events and per-request deadlines (one
//!   `swimble-chat-filter-deadlines` thread), never by waiting there. A
//!   closed receiver (only possible if plugin-main stopped) means Pass.
//! * `resolve_filter`: verdict must be PASS/REPLACE/DROP
//!   (`SWIMBLE_INVALID_ARG`, the request stays pending); a REPLACE html must
//!   be UTF-8 ≤ [`MAX_HTML`] (`SWIMBLE_TOO_LARGE`). Answers after the budget
//!   (or after the plugin was skipped) are `SWIMBLE_TIMEOUT` for
//!   [`RECENT_REQUESTS`] after the id was issued; ids never issued, owned by
//!   another plugin (pending or not) or older than that are
//!   `SWIMBLE_NOT_FOUND`.
//! * "Enable order" is the order in which plugins last switched the
//!   direction's filter from disabled to enabled.
//! * Messages sent by plugins (`send_message`) skip the outgoing filter
//!   chain: only user-composed messages are filtered.
//! * Slash commands (`SWIMBLE_CAP_CHAT_FILTER`): `register_command` takes
//!   `{"name","summary"?,"usage"?,"completions"?}`; names are
//!   `[a-z0-9_-]{1,32}` (a leading `/` is stripped), at most
//!   [`MAX_COMMANDS`] per plugin, a name owned by another plugin is
//!   `SWIMBLE_BUSY`; re-registering replaces. [`run_command`] is called by
//!   the composer before sending (`/name args`, name matched
//!   case-insensitively) and delivers `SWIMBLE_EV_CHAT_COMMAND` (conn, JSON
//!   `{"name","args","channel"}`); [`commands`] lists registered commands for
//!   autocompletion; registry changes call
//!   `PluginUiDelegate::chat_commands_changed`.
//! * `post_card` (`SWIMBLE_CAP_CHAT_WRITE`): `{"title"?,"tree":{sui/1},
//!   "reply_to"?}`, the tree validated like `swimble.ui` →
//!   `PluginUiDelegate::post_chat_card(conn, plugin_key, json)` (normalized).
//! * Detach ([`forget_plugin`], via `ui::clear_plugin`) drops the plugin's
//!   commands and filters and passes any filter step it still owns.

use super::ui::support::{
    self, arg_str, notify_swift, post_to_plugin, visible_conn, visible_synced_conn,
};
use crate::plugin_host::connections::{ConnId, ConnSnapshot, TextTarget};
use crate::plugin_host::dispatcher::plugin_main;
use crate::plugin_host::ext::abi::*;
use crate::plugin_host::ext::ui_tree;
use crate::plugin_host::ext::{ffi_status_cap, HostInstance, OwnedEvent};
use crate::plugin_host::ids::PluginId;
use crate::plugin_host::{manager, PluginState};
use parking_lot::{Condvar, Mutex};
use serde_json::{Map, Value};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_CHAT;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_CHAT_VERSION;
/// Time each filtering plugin has to answer.
pub const FILTER_BUDGET: Duration = Duration::from_millis(50);
/// Largest message html accepted from plugins.
pub const MAX_HTML: usize = 256 * 1024;
/// Commands per plugin.
pub const MAX_COMMANDS: usize = 32;
/// Completions per command.
pub const MAX_COMPLETIONS: usize = 64;
/// How long the owner of an issued filter request id is remembered (late
/// answers by the owner are `SWIMBLE_TIMEOUT` meanwhile).
pub const RECENT_REQUESTS: Duration = Duration::from_secs(10);

static VTABLE: SwimbleChatV1 = SwimbleChatV1 {
    struct_size: struct_size_of::<SwimbleChatV1>(),
    send_message: Some(chat_send_message),
    register_command: Some(chat_register_command),
    unregister_command: Some(chat_unregister_command),
    set_incoming_filter: Some(chat_set_incoming_filter),
    set_outgoing_filter: Some(chat_set_outgoing_filter),
    resolve_filter: Some(chat_resolve_filter),
    post_card: Some(chat_post_card),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleChatV1> {
    Some(&VTABLE)
}

/// Result of running a message through plugin filters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilterOutcome {
    Pass,
    Replace(String),
    Drop,
}

/// A registered composer command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub plugin_key: String,
    pub name: String,
    pub summary: String,
    pub usage: String,
    /// Static argument completions offered by the composer.
    pub completions: Vec<String>,
}

fn resolved(outcome: FilterOutcome) -> oneshot::Receiver<FilterOutcome> {
    let (tx, rx) = oneshot::channel();
    let _ = tx.send(outcome);
    rx
}

// ---------------------------------------------------------------------------
// Filter registry and chains
// ---------------------------------------------------------------------------

struct FilterReg {
    inst: &'static HostInstance,
    /// Enable sequence number of the incoming filter (`None` = disabled).
    incoming: Option<u64>,
    /// Enable sequence number of the outgoing filter (`None` = disabled).
    outgoing: Option<u64>,
}

impl FilterReg {
    fn seq(&self, outgoing: bool) -> Option<u64> {
        if outgoing {
            self.outgoing
        } else {
            self.incoming
        }
    }
}

static NEXT_ENABLE: AtomicU64 = AtomicU64::new(1);

fn filters() -> &'static Mutex<BTreeMap<PluginId, FilterReg>> {
    static F: OnceLock<Mutex<BTreeMap<PluginId, FilterReg>>> = OnceLock::new();
    F.get_or_init(Default::default)
}

struct Chain {
    conn: ConnId,
    actor: Option<u32>,
    outgoing: bool,
    original: String,
    html: String,
    remaining: VecDeque<PluginId>,
    tx: oneshot::Sender<FilterOutcome>,
}

impl Chain {
    fn finish(self) {
        let outcome = if self.html == self.original {
            FilterOutcome::Pass
        } else {
            FilterOutcome::Replace(self.html)
        };
        let _ = self.tx.send(outcome);
    }
}

struct Step {
    plugin: PluginId,
    chain: Chain,
}

fn pending() -> &'static Mutex<HashMap<u64, Step>> {
    static P: OnceLock<Mutex<HashMap<u64, Step>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

static NEXT_FILTER: AtomicU64 = AtomicU64::new(1);

/// Owners of recently issued request ids, oldest first.
#[derive(Default)]
struct Recent {
    owners: HashMap<u64, PluginId>,
    order: VecDeque<(Instant, u64)>,
}

impl Recent {
    fn prune(&mut self, now: Instant) {
        while let Some(&(t, id)) = self.order.front() {
            if now.duration_since(t) < RECENT_REQUESTS {
                break;
            }
            self.order.pop_front();
            self.owners.remove(&id);
        }
    }
}

fn recent() -> &'static Mutex<Recent> {
    static R: OnceLock<Mutex<Recent>> = OnceLock::new();
    R.get_or_init(Default::default)
}

fn remember_request(req: u64, owner: PluginId) {
    let now = Instant::now();
    let mut r = recent().lock();
    r.prune(now);
    r.owners.insert(req, owner);
    r.order.push_back((now, req));
}

/// Whether `owner` was issued `req` within [`RECENT_REQUESTS`].
fn recently_owned(req: u64, owner: PluginId) -> bool {
    let mut r = recent().lock();
    r.prune(Instant::now());
    r.owners.get(&req) == Some(&owner)
}

/// Deadline queue served by one thread.
struct Deadlines {
    heap: Mutex<BinaryHeap<Reverse<(Instant, u64)>>>,
    cv: Condvar,
}

fn deadlines() -> &'static Deadlines {
    static D: OnceLock<&'static Deadlines> = OnceLock::new();
    D.get_or_init(|| {
        let d: &'static Deadlines = Box::leak(Box::new(Deadlines {
            heap: Mutex::new(BinaryHeap::new()),
            cv: Condvar::new(),
        }));
        let spawned = std::thread::Builder::new()
            .name("swimble-chat-filter-deadlines".into())
            .spawn(move || deadline_loop(d));
        if let Err(e) = spawned {
            crate::log!("[plugins] chat filter deadline thread failed: {e}");
        }
        d
    })
}

fn deadline_loop(d: &'static Deadlines) {
    let mut heap = d.heap.lock();
    loop {
        let now = Instant::now();
        match heap.peek().copied() {
            None => d.cv.wait(&mut heap),
            Some(Reverse((due, req))) if due <= now => {
                heap.pop();
                drop(heap);
                expire(req);
                heap = d.heap.lock();
            }
            Some(Reverse((due, _))) => {
                d.cv.wait_until(&mut heap, due);
            }
        }
    }
}

fn schedule_deadline(req: u64, due: Instant) {
    let d = deadlines();
    d.heap.lock().push(Reverse((due, req)));
    d.cv.notify_one();
}

/// The budget of `req` ran out: apply the default PASS.
fn expire(req: u64) {
    let step = pending().lock().remove(&req);
    if let Some(step) = step {
        post_advance(step.chain);
    }
}

/// Continue `chain` on plugin-main. If plugin-main is gone, finish now.
fn post_advance(chain: Chain) {
    let slot = Arc::new(Mutex::new(Some(chain)));
    let job_slot = Arc::clone(&slot);
    let posted = plugin_main().post(move || {
        if let Some(chain) = job_slot.lock().take() {
            advance(chain);
        }
    });
    if posted.is_err() {
        if let Some(chain) = slot.lock().take() {
            chain.finish();
        }
    }
}

fn filter_enabled(id: PluginId, outgoing: bool) -> bool {
    filters()
        .lock()
        .get(&id)
        .is_some_and(|r| r.seq(outgoing).is_some())
}

fn filter_event(req: u64, chain: &Chain) -> OwnedEvent {
    let flags = SWIMBLE_TEXTF_FILTER
        | if chain.outgoing {
            SWIMBLE_TEXTF_OUTGOING
        } else {
            SWIMBLE_TEXTF_INCOMING
        };
    OwnedEvent::new(
        SWIMBLE_EV_TEXT_MESSAGE,
        chain.conn.raw(),
        req,
        flags,
        serde_json::json!({
            "actor": chain.actor,
            "channels": [],
            "users": [],
            "trees": [],
            "html": chain.html,
        })
        .to_string(),
    )
}

/// Offer the message to the next eligible plugin (plugin-main only).
fn advance(mut chain: Chain) {
    while let Some(pid) = chain.remaining.pop_front() {
        let Some(plugin) = manager().plugin(pid) else {
            continue;
        };
        if plugin.state() != PluginState::Active || !plugin.admits(chain.conn) {
            continue;
        }
        let Some(att) = plugin.attachment() else {
            continue;
        };
        let inst = att.instance;
        if inst.is_detached()
            || inst.granted_caps() & SWIMBLE_CAP_CHAT_FILTER == 0
            || !filter_enabled(pid, chain.outgoing)
        {
            continue;
        }
        let req = NEXT_FILTER.fetch_add(1, Ordering::Relaxed);
        remember_request(req, pid);
        let ev = filter_event(req, &chain);
        pending().lock().insert(req, Step { plugin: pid, chain });
        schedule_deadline(req, Instant::now() + FILTER_BUDGET);
        // No lock held: the plugin may resolve re-entrantly.
        att.deliver(&ev.as_abi());
        return;
    }
    chain.finish();
}

fn start_filter(
    conn: ConnId,
    actor: Option<u32>,
    html: &str,
    outgoing: bool,
) -> oneshot::Receiver<FilterOutcome> {
    let mut order: Vec<(u64, PluginId)> = filters()
        .lock()
        .iter()
        .filter(|(_, r)| {
            !r.inst.is_detached() && r.inst.granted_caps() & SWIMBLE_CAP_CHAT_FILTER != 0
        })
        .filter_map(|(id, r)| r.seq(outgoing).map(|seq| (seq, *id)))
        .collect();
    order.sort_unstable();
    let remaining: VecDeque<PluginId> = order.into_iter().map(|(_, id)| id).collect();
    if remaining.is_empty() {
        return resolved(FilterOutcome::Pass);
    }
    let (tx, rx) = oneshot::channel();
    post_advance(Chain {
        conn,
        actor,
        outgoing,
        original: html.to_string(),
        html: html.to_string(),
        remaining,
        tx,
    });
    rx
}

/// Run an incoming message through enabled incoming filters. Returns at
/// once; the receiver yields the final outcome (Pass if no plugin filters).
pub fn filter_incoming(
    conn: ConnId,
    actor: Option<u32>,
    html: &str,
) -> oneshot::Receiver<FilterOutcome> {
    start_filter(conn, actor, html, false)
}

/// Run a user-composed outgoing message through enabled outgoing filters.
/// Returns at once; see [`filter_incoming`]. The event's `actor` is the
/// local session.
pub fn filter_outgoing(conn: ConnId, html: &str) -> oneshot::Receiver<FilterOutcome> {
    let actor = manager()
        .connections
        .get(conn)
        .and_then(|c| c.snapshot().local_session);
    start_filter(conn, actor, html, true)
}

fn set_filter(inst: &'static HostInstance, outgoing: bool, enabled: bool) -> i32 {
    let mut f = filters().lock();
    if enabled && super::ui::is_retired(inst) {
        return SWIMBLE_DETACHED;
    }
    let reg = f.entry(inst.plugin_id).or_insert(FilterReg {
        inst,
        incoming: None,
        outgoing: None,
    });
    if !std::ptr::eq(reg.inst, inst) {
        // Left behind by an earlier instance with the same id (cannot
        // normally happen: ids are never reused).
        *reg = FilterReg {
            inst,
            incoming: None,
            outgoing: None,
        };
    }
    let dir = if outgoing {
        &mut reg.outgoing
    } else {
        &mut reg.incoming
    };
    match (enabled, dir.is_some()) {
        (true, false) => *dir = Some(NEXT_ENABLE.fetch_add(1, Ordering::Relaxed)),
        (false, _) => *dir = None,
        (true, true) => {}
    }
    if reg.incoming.is_none() && reg.outgoing.is_none() {
        f.remove(&inst.plugin_id);
    }
    SWIMBLE_OK
}

unsafe extern "C" fn chat_set_incoming_filter(host: HostPtr, enabled: bool) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_CHAT_FILTER, |inst| {
        set_filter(inst, false, enabled)
    })
}

unsafe extern "C" fn chat_set_outgoing_filter(host: HostPtr, enabled: bool) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_CHAT_FILTER, |inst| {
        set_filter(inst, true, enabled)
    })
}

unsafe extern "C" fn chat_resolve_filter(
    host: HostPtr,
    request: u64,
    verdict: i32,
    replacement: SwimbleStr,
) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_CHAT_FILTER, |inst| {
        let replacement = match verdict {
            SWIMBLE_FILTER_PASS | SWIMBLE_FILTER_DROP => None,
            SWIMBLE_FILTER_REPLACE => match arg_str(replacement) {
                Ok(s) if s.len() <= MAX_HTML => Some(s.to_string()),
                Ok(_) => return SWIMBLE_TOO_LARGE,
                Err(e) => return e,
            },
            _ => return SWIMBLE_INVALID_ARG,
        };
        let step = {
            let mut p = pending().lock();
            match p.get(&request) {
                Some(s) if s.plugin == inst.plugin_id => p.remove(&request),
                Some(_) => return SWIMBLE_NOT_FOUND,
                None => {
                    return if recently_owned(request, inst.plugin_id) {
                        SWIMBLE_TIMEOUT
                    } else {
                        SWIMBLE_NOT_FOUND
                    }
                }
            }
        };
        let Some(mut step) = step else {
            return SWIMBLE_INTERNAL;
        };
        if verdict == SWIMBLE_FILTER_DROP {
            let _ = step.chain.tx.send(FilterOutcome::Drop);
        } else {
            if let Some(html) = replacement {
                step.chain.html = html;
            }
            post_advance(step.chain);
        }
        SWIMBLE_OK
    })
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

struct CommandReg {
    inst: &'static HostInstance,
    spec: CommandSpec,
}

fn command_registry() -> &'static Mutex<BTreeMap<String, CommandReg>> {
    static C: OnceLock<Mutex<BTreeMap<String, CommandReg>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn valid_command_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Parse a command spec (owner filled in by the caller).
pub(crate) fn parse_command(json: &str) -> Result<CommandSpec, i32> {
    let obj = support::parse_object(json, 64 * 1024)?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .ok_or(SWIMBLE_INVALID_ARG)?;
    let name = name.strip_prefix('/').unwrap_or(name);
    if !valid_command_name(name) {
        return Err(SWIMBLE_INVALID_ARG);
    }
    let summary = support::opt_string(&obj, "summary", 256)?.unwrap_or_default();
    let usage = support::opt_string(&obj, "usage", 256)?.unwrap_or_else(|| format!("/{name}"));
    let completions = match obj.get("completions") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) if a.len() <= MAX_COMPLETIONS => a
            .iter()
            .map(|c| match c {
                Value::String(s) if s.len() <= 128 => Ok(s.clone()),
                Value::String(_) => Err(SWIMBLE_TOO_LARGE),
                _ => Err(SWIMBLE_INVALID_ARG),
            })
            .collect::<Result<_, _>>()?,
        Some(Value::Array(_)) => return Err(SWIMBLE_TOO_LARGE),
        Some(_) => return Err(SWIMBLE_INVALID_ARG),
    };
    Ok(CommandSpec {
        plugin_key: String::new(),
        name: name.to_string(),
        summary,
        usage,
        completions,
    })
}

fn notify_commands_changed() {
    notify_swift(|d| d.chat_commands_changed());
}

unsafe extern "C" fn chat_register_command(host: HostPtr, json: SwimbleStr) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_CHAT_FILTER, |inst| {
        let mut spec = match arg_str(json).and_then(parse_command) {
            Ok(s) => s,
            Err(e) => return e,
        };
        spec.plugin_key = inst.plugin_key.clone();
        let mut reg = command_registry().lock();
        if super::ui::is_retired(inst) {
            return SWIMBLE_DETACHED;
        }
        // Entries of detached instances are dead.
        reg.retain(|_, r| !r.inst.is_detached());
        match reg.get(&spec.name) {
            Some(r) if r.inst.plugin_id != inst.plugin_id => return SWIMBLE_BUSY,
            Some(_) => {}
            None => {
                let mine = reg
                    .values()
                    .filter(|r| r.inst.plugin_id == inst.plugin_id)
                    .count();
                if mine >= MAX_COMMANDS {
                    return SWIMBLE_BUSY;
                }
            }
        }
        reg.insert(spec.name.clone(), CommandReg { inst, spec });
        notify_commands_changed();
        SWIMBLE_OK
    })
}

unsafe extern "C" fn chat_unregister_command(host: HostPtr, name: SwimbleStr) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_CHAT_FILTER, |inst| {
        let name = match arg_str(name) {
            Ok(n) => n.strip_prefix('/').unwrap_or(n),
            Err(e) => return e,
        };
        let mut reg = command_registry().lock();
        match reg.get(name) {
            Some(r) if r.inst.plugin_id == inst.plugin_id => {
                reg.remove(name);
                notify_commands_changed();
                SWIMBLE_OK
            }
            _ => SWIMBLE_NOT_FOUND,
        }
    })
}

/// Split `/name args` into `(lower-case name, trimmed args)`.
pub(crate) fn split_command(line: &str) -> Option<(String, &str)> {
    let rest = line.trim_start().strip_prefix('/')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let name = &rest[..end];
    if name.is_empty() {
        return None;
    }
    Some((name.to_ascii_lowercase(), rest[end..].trim()))
}

/// If `line` is `/name args` for a registered command whose plugin can see
/// `conn`, deliver `SWIMBLE_EV_CHAT_COMMAND` and return true (the line is
/// not sent). Unknown commands return false (the composer sends the line).
pub fn run_command(conn: ConnId, channel: i32, line: &str) -> bool {
    let Some((name, args)) = split_command(line) else {
        return false;
    };
    let owner = {
        let reg = command_registry().lock();
        match reg.get(&name) {
            Some(r) if !r.inst.is_detached() => r.inst.plugin_id,
            _ => return false,
        }
    };
    let Some(plugin) = manager().plugin(owner) else {
        return false;
    };
    let caps_ok = plugin
        .attachment()
        .is_some_and(|a| a.instance.granted_caps() & SWIMBLE_CAP_CHAT_FILTER != 0);
    if plugin.state() != PluginState::Active
        || !caps_ok
        || manager().connections.get(conn).is_none()
        || !plugin.admits(conn)
    {
        return false;
    }
    let ev = OwnedEvent::new(
        SWIMBLE_EV_CHAT_COMMAND,
        conn.raw(),
        0,
        0,
        serde_json::json!({ "name": name, "args": args, "channel": channel }).to_string(),
    );
    post_to_plugin(owner, ev)
}

/// Registered commands, for autocompletion (sorted by name).
pub fn commands() -> Vec<CommandSpec> {
    command_registry()
        .lock()
        .values()
        .filter(|r| !r.inst.is_detached())
        .map(|r| r.spec.clone())
        .collect()
}

// ---------------------------------------------------------------------------
// Sending and cards
// ---------------------------------------------------------------------------

/// Parse a send target against the connection's snapshot.
pub(crate) fn parse_target(json: &str, snap: &ConnSnapshot) -> Result<TextTarget, i32> {
    let obj = support::parse_object(json, 64 * 1024)?;
    let mut t = TextTarget::default();
    if let Some(ch) = obj.get("channel").filter(|v| !v.is_null()) {
        let id = ch
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .filter(|n| *n >= 0)
            .ok_or(SWIMBLE_INVALID_ARG)?;
        snap.channel(id).ok_or(SWIMBLE_NOT_FOUND)?;
        if support::opt_bool(&obj, "tree", false)? {
            t.trees.push(id);
        } else {
            t.channels.push(id);
        }
    } else if let Some(users) = obj.get("users").filter(|v| !v.is_null()) {
        let users = users.as_array().ok_or(SWIMBLE_INVALID_ARG)?;
        if users.is_empty() || users.len() > 512 {
            return Err(SWIMBLE_INVALID_ARG);
        }
        for u in users {
            let s = u
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or(SWIMBLE_INVALID_ARG)?;
            snap.user(s).ok_or(SWIMBLE_NOT_FOUND)?;
            if !t.users.contains(&s) {
                t.users.push(s);
            }
        }
    } else if obj.get("current").and_then(Value::as_bool) == Some(true) {
        let me = snap
            .local_session
            .and_then(|s| snap.user(s))
            .ok_or(SWIMBLE_NOT_FOUND)?;
        t.channels.push(me.channel_id);
    } else {
        return Err(SWIMBLE_INVALID_ARG);
    }
    Ok(t)
}

/// `html` without its `<img ...>` tags (case-insensitive), for the text
/// limit check of [`check_length`].
fn strip_img_tags(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut pos = 0;
    while let Some(i) = lower[pos..].find("<img") {
        let start = pos + i;
        let after = lower.as_bytes().get(start + 4).copied();
        if !matches!(after, None | Some(b'>' | b'/'))
            && !after.is_some_and(|b| b.is_ascii_whitespace())
        {
            // e.g. `<imgx`: not an img tag.
            out.push_str(&html[pos..start + 4]);
            pos = start + 4;
            continue;
        }
        out.push_str(&html[pos..start]);
        match lower[start..].find('>') {
            Some(end) => pos = start + end + 1,
            None => {
                pos = html.len();
                break;
            }
        }
    }
    out.push_str(&html[pos..]);
    out
}

/// Check `html` against [`MAX_HTML`] and the server limits in `snap`,
/// mirroring Murmur's `Server::isTextAllowed` (lengths in UTF-16 units):
/// reject when an image limit is set and exceeded; accept when no text
/// limit is set or the text fits; reject markup-free text over the text
/// limit; otherwise compare the html minus image data with the text limit.
/// Murmur keeps the markup but drops `<img src>` values there; this drops
/// whole `<img>` tags, so it is never stricter than the server (which still
/// has the final say via a `TextTooLong` denial).
pub(crate) fn check_length(html: &str, snap: &ConnSnapshot) -> Result<(), i32> {
    if html.is_empty() {
        return Err(SWIMBLE_INVALID_ARG);
    }
    if html.len() > MAX_HTML {
        return Err(SWIMBLE_TOO_LARGE);
    }
    let text = snap.max_message_length as usize;
    let image = snap.max_image_length as usize;
    let len = html.encode_utf16().count();
    if image > 0 && len > image {
        return Err(SWIMBLE_TOO_LARGE);
    }
    if text == 0 || len <= text {
        return Ok(());
    }
    if !html.contains('<') {
        return Err(SWIMBLE_TOO_LARGE);
    }
    if strip_img_tags(html).encode_utf16().count() <= text {
        Ok(())
    } else {
        Err(SWIMBLE_TOO_LARGE)
    }
}

unsafe extern "C" fn chat_send_message(
    host: HostPtr,
    conn: mumble_connection_t,
    target: SwimbleStr,
    html: SwimbleStr,
) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_CHAT_WRITE, |inst| {
        let r = (|| -> Result<(), i32> {
            let target = arg_str(target)?;
            let html = arg_str(html)?;
            let (_, c) = visible_synced_conn(inst, conn)?;
            let snap = c.snapshot();
            let t = parse_target(target, &snap)?;
            check_length(html, &snap)?;
            c.send_text_message(&t, html).map_err(|e| e.to_swimble())
        })();
        r.map_or_else(|e| e, |()| SWIMBLE_OK)
    })
}

/// Validate and normalize a card.
pub(crate) fn normalize_card(json: &str) -> Result<Value, i32> {
    let obj = support::parse_object(json, ui_tree::MAX_TREE_BYTES + 8 * 1024)?;
    let tree = obj.get("tree").ok_or(SWIMBLE_INVALID_ARG)?;
    if !tree.is_object() {
        return Err(SWIMBLE_INVALID_ARG);
    }
    let tree = ui_tree::validate_document(&tree.to_string()).map_err(|e| e.status())?;
    let mut out = Map::new();
    if let Some(t) = support::opt_string(&obj, "title", 256)? {
        out.insert("title".into(), Value::String(t));
    }
    out.insert("tree".into(), tree);
    match obj.get("reply_to") {
        None | Some(Value::Null) => {}
        Some(v @ Value::String(s)) if s.len() <= 256 => {
            out.insert("reply_to".into(), v.clone());
        }
        Some(v @ Value::Number(_)) => {
            out.insert("reply_to".into(), v.clone());
        }
        Some(_) => return Err(SWIMBLE_INVALID_ARG),
    }
    Ok(Value::Object(out))
}

unsafe extern "C" fn chat_post_card(
    host: HostPtr,
    conn: mumble_connection_t,
    json: SwimbleStr,
) -> i32 {
    ffi_status_cap(host, SWIMBLE_CAP_CHAT_WRITE, |inst| {
        let r = (|| -> Result<(), i32> {
            let card = normalize_card(arg_str(json)?)?;
            let (cid, _) = visible_conn(inst, conn)?;
            let (key, raw, json) = (inst.plugin_key.clone(), cid.raw(), card.to_string());
            notify_swift(move |d| d.post_chat_card(raw, key, json));
            Ok(())
        })();
        r.map_or_else(|e| e, |()| SWIMBLE_OK)
    })
}

/// Drop the commands and filters of a detached plugin; pass any filter step
/// it still owns so chains do not wait for its budget.
pub fn forget_plugin(instance: &HostInstance) {
    {
        let mut f = filters().lock();
        if f.get(&instance.plugin_id)
            .is_some_and(|r| std::ptr::eq(r.inst, instance))
        {
            f.remove(&instance.plugin_id);
        }
    }
    {
        let mut reg = command_registry().lock();
        let before = reg.len();
        reg.retain(|_, r| r.inst.plugin_id != instance.plugin_id);
        if reg.len() != before {
            notify_commands_changed();
        }
    }
    let steps: Vec<Step> = {
        let mut p = pending().lock();
        let ids: Vec<u64> = p
            .iter()
            .filter(|(_, s)| s.plugin == instance.plugin_id)
            .map(|(id, _)| *id)
            .collect();
        ids.into_iter().filter_map(|id| p.remove(&id)).collect()
    };
    for s in steps {
        post_advance(s.chain);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::connections::{HostConnection, SnapChannel, SnapUser};
    use crate::plugin_host::ext::new_instance;
    use crate::plugin_host::testing::{self, FakeCall, FakeConnection, RecordingDelegate};

    fn flush() {
        plugin_main().call_api(|| ()).unwrap();
    }

    fn s(x: &str) -> SwimbleStr {
        SwimbleStr::new(x)
    }

    fn world() -> Arc<FakeConnection> {
        let fake = FakeConnection::new();
        fake.update(|s| {
            s.synchronized = true;
            s.local_session = Some(1);
            s.channels = vec![
                Arc::new(SnapChannel {
                    id: 0,
                    name: "Root".into(),
                    ..Default::default()
                }),
                Arc::new(SnapChannel {
                    id: 3,
                    parent: Some(0),
                    name: "Games".into(),
                    ..Default::default()
                }),
            ];
            s.users = vec![
                Arc::new(SnapUser {
                    session: 1,
                    name: "me".into(),
                    channel_id: 3,
                    ..Default::default()
                }),
                Arc::new(SnapUser {
                    session: 9,
                    name: "ann".into(),
                    ..Default::default()
                }),
            ];
        });
        fake
    }

    /// Filter request ids of TEXT_MESSAGE filter events in a fake log.
    fn filter_ids(log: &[String]) -> Vec<u64> {
        let p = format!("ev:{SWIMBLE_EV_TEXT_MESSAGE}:");
        log.iter()
            .filter(|l| l.starts_with(&p))
            .map(|l| l.split(':').nth(3).unwrap().parse().unwrap())
            .collect()
    }

    #[test]
    fn command_parsing_and_split() {
        let c =
            parse_command(r#"{"name":"/roll","summary":"Roll dice","completions":["1d6","2d6"]}"#)
                .unwrap();
        assert_eq!((c.name.as_str(), c.usage.as_str()), ("roll", "/roll"));
        assert_eq!(c.completions, vec!["1d6", "2d6"]);
        for bad in [
            "x",
            r#"{}"#,
            r#"{"name":""}"#,
            r#"{"name":"Roll"}"#,
            r#"{"name":"ro ll"}"#,
            r#"{"name":"roll","completions":[1]}"#,
            r#"{"name":"roll","completions":"1d6"}"#,
            r#"{"name":"roll","summary":3}"#,
        ] {
            assert_eq!(parse_command(bad).err(), Some(SWIMBLE_INVALID_ARG), "{bad}");
        }
        assert_eq!(
            parse_command(&format!(r#"{{"name":"{}"}}"#, "a".repeat(33))).err(),
            Some(SWIMBLE_INVALID_ARG)
        );
        assert_eq!(split_command("/Roll  2d6 "), Some(("roll".into(), "2d6")));
        assert_eq!(split_command("  /me"), Some(("me".into(), "")));
        assert_eq!(split_command("hello"), None);
        assert_eq!(split_command("/ x"), None);
    }

    #[test]
    fn targets_lengths_and_cards() {
        let fake = world();
        let snap = fake.snapshot();
        let t = parse_target(r#"{"channel":3}"#, &snap).unwrap();
        assert_eq!(t.channels, vec![3]);
        let t = parse_target(r#"{"channel":3,"tree":true}"#, &snap).unwrap();
        assert_eq!(t.trees, vec![3]);
        let t = parse_target(r#"{"users":[9,1,9]}"#, &snap).unwrap();
        assert_eq!(t.users, vec![9, 1]);
        let t = parse_target(r#"{"current":true}"#, &snap).unwrap();
        assert_eq!(t.channels, vec![3]);
        assert_eq!(
            parse_target(r#"{"channel":4}"#, &snap).err(),
            Some(SWIMBLE_NOT_FOUND)
        );
        assert_eq!(
            parse_target(r#"{"users":[5]}"#, &snap).err(),
            Some(SWIMBLE_NOT_FOUND)
        );
        for bad in [
            r#"{}"#,
            r#"{"users":[]}"#,
            r#"{"channel":"3"}"#,
            r#"{"current":false}"#,
            "7",
        ] {
            assert_eq!(
                parse_target(bad, &snap).err(),
                Some(SWIMBLE_INVALID_ARG),
                "{bad}"
            );
        }
        let mut snap2 = ConnSnapshot::clone(&snap);
        snap2.local_session = None;
        assert_eq!(
            parse_target(r#"{"current":true}"#, &snap2).err(),
            Some(SWIMBLE_NOT_FOUND)
        );

        assert_eq!(check_length("", &snap), Err(SWIMBLE_INVALID_ARG));
        assert!(check_length("hi", &snap).is_ok());
        snap2.max_message_length = 5;
        snap2.max_image_length = 50;
        assert!(check_length("héllo", &snap2).is_ok());
        assert_eq!(check_length("hello!", &snap2), Err(SWIMBLE_TOO_LARGE));
        assert!(check_length("<img src=x>12345", &snap2).is_ok());
        // Murmur counts UTF-16 units: astral characters count twice.
        assert!(check_length("\u{1F600}abc", &snap2).is_ok());
        assert_eq!(
            check_length("\u{1F600}abcd", &snap2),
            Err(SWIMBLE_TOO_LARGE)
        );
        // Markup is kept for the text limit (as in Murmur), image tags not.
        assert_eq!(check_length("<b>hello</b>", &snap2), Err(SWIMBLE_TOO_LARGE));
        assert!(check_length("<IMG\nsrc=\"data:,xyz\"/>ab", &snap2).is_ok());
        assert_eq!(check_length("<imgx>abc", &snap2), Err(SWIMBLE_TOO_LARGE));
        // Over the image limit.
        assert_eq!(
            check_length(&format!("<img src=\"{}\">", "x".repeat(60)), &snap2),
            Err(SWIMBLE_TOO_LARGE)
        );
        // Unlimited image length: only the text minus images counts.
        snap2.max_image_length = 0;
        assert!(check_length(&format!("<img src=\"{}\">hi", "x".repeat(600)), &snap2).is_ok());
        // Murmur defaults.
        snap2.max_message_length = 5000;
        snap2.max_image_length = 131_072;
        assert!(check_length(
            &format!("<img src=\"data:image/png;base64,{}\">", "A".repeat(90_000)),
            &snap2
        )
        .is_ok());
        assert_eq!(
            check_length(&"x".repeat(5001), &snap2),
            Err(SWIMBLE_TOO_LARGE)
        );
        assert!(check_length(&"x".repeat(5000), &snap2).is_ok());
        // No limits known.
        snap2.max_message_length = 0;
        snap2.max_image_length = 0;
        assert!(check_length(&"x".repeat(100_000), &snap2).is_ok());
        assert_eq!(
            check_length(&"x".repeat(MAX_HTML + 1), &snap),
            Err(SWIMBLE_TOO_LARGE)
        );

        let card = normalize_card(
            r#"{"title":"Roll","tree":{"v":"sui/1","root":{"type":"text","text":"6"}},"reply_to":"m1","x":1}"#,
        )
        .unwrap();
        assert!(card.get("x").is_none());
        assert_eq!(card["reply_to"], "m1");
        for bad in [
            r#"{}"#,
            r#"{"tree":5}"#,
            r#"{"tree":{"root":{}}}"#,
            r#"{"tree":{"v":"sui/1","root":{"type":"text","text":"6"}},"reply_to":[1]}"#,
        ] {
            assert_eq!(
                normalize_card(bad).err(),
                Some(SWIMBLE_INVALID_ARG),
                "{bad}"
            );
        }
    }

    #[test]
    fn no_filters_resolves_immediately() {
        let _g = testing::fake_lock();
        let mut rx = filter_incoming(ConnId(123_456), None, "hi");
        assert_eq!(rx.try_recv().unwrap(), FilterOutcome::Pass);
    }

    #[test]
    fn caps_and_unknown_requests() {
        let _g = testing::fake_lock();
        let vt = vtable().unwrap();
        let none = new_instance(PluginId(9980), "chat-nocap", SWIMBLE_CAP_UI);
        let h0 = none.as_host_ptr();
        assert_eq!(
            unsafe { vt.set_incoming_filter.unwrap()(h0, true) },
            SWIMBLE_DENIED
        );
        assert_eq!(
            unsafe { vt.register_command.unwrap()(h0, s(r#"{"name":"x"}"#)) },
            SWIMBLE_DENIED
        );
        assert_eq!(
            unsafe { vt.send_message.unwrap()(h0, 0, s(r#"{"current":true}"#), s("hi")) },
            SWIMBLE_DENIED
        );
        assert_eq!(
            unsafe { vt.post_card.unwrap()(h0, 0, s("{}")) },
            SWIMBLE_DENIED
        );
        let inst = new_instance(
            PluginId(9981),
            "chat-args",
            SWIMBLE_CAP_CHAT_FILTER | SWIMBLE_CAP_CHAT_WRITE,
        );
        let h = inst.as_host_ptr();
        let resolve = vt.resolve_filter.unwrap();
        assert_eq!(
            unsafe { resolve(h, 1, 7, SwimbleStr::EMPTY) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            unsafe { resolve(h, u64::MAX, SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_NOT_FOUND
        );
        let big = "x".repeat(MAX_HTML + 1);
        assert_eq!(
            unsafe { resolve(h, 1, SWIMBLE_FILTER_REPLACE, s(&big)) },
            SWIMBLE_TOO_LARGE
        );
        // Not in the manager: no connection is visible.
        assert_eq!(
            unsafe { vt.send_message.unwrap()(h, 0, s(r#"{"current":true}"#), s("hi")) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe {
                vt.post_card.unwrap()(
                    h,
                    0,
                    s(r#"{"tree":{"v":"sui/1","root":{"type":"text","text":"6"}}}"#),
                )
            },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { vt.unregister_command.unwrap()(h, s("nope")) },
            SWIMBLE_NOT_FOUND
        );
        // Filter flags on/off leave no registration behind.
        assert_eq!(
            unsafe { vt.set_incoming_filter.unwrap()(h, true) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { vt.set_incoming_filter.unwrap()(h, false) },
            SWIMBLE_OK
        );
        assert!(!filters().lock().contains_key(&inst.plugin_id));
    }

    #[test]
    fn filters_run_in_enable_order_and_foreign_ids() {
        let _g = testing::fake_lock();
        let m = manager();
        let fake = world();
        let conn = fake.clone() as Arc<dyn HostConnection>;
        let c = m.connections.register(&conn, 1);
        m.set_focused_connection(Some(c));
        flush();
        let caps = SWIMBLE_CAP_CHAT_FILTER;
        let x = m
            .activate(testing::fake_extension_activation("chat-order-x", caps))
            .unwrap();
        let y = m
            .activate(testing::fake_extension_activation("chat-order-y", caps))
            .unwrap();
        assert!(x.id < y.id);
        let hx = x.attachment().unwrap().instance.as_host_ptr();
        let hy = y.attachment().unwrap().instance.as_host_ptr();
        let vt = vtable().unwrap();
        let resolve = vt.resolve_filter.unwrap();
        flush();
        testing::fake_log_take();

        // y (loaded later) enables first: it filters first.
        assert_eq!(
            unsafe { vt.set_incoming_filter.unwrap()(hy, true) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { vt.set_incoming_filter.unwrap()(hx, true) },
            SWIMBLE_OK
        );
        // Re-enabling an enabled filter keeps its place.
        assert_eq!(
            unsafe { vt.set_incoming_filter.unwrap()(hy, true) },
            SWIMBLE_OK
        );
        let rx = filter_incoming(c, None, "m");
        flush();
        let ids = filter_ids(&testing::fake_log_take());
        assert_eq!(ids.len(), 1);
        assert_eq!(
            unsafe { resolve(hx, ids[0], SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { resolve(hy, ids[0], SWIMBLE_FILTER_REPLACE, s("M")) },
            SWIMBLE_OK
        );
        flush();
        let ids2 = filter_ids(&testing::fake_log_take());
        assert_eq!(ids2.len(), 1);
        assert_eq!(
            unsafe { resolve(hx, ids2[0], SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_OK
        );
        assert_eq!(
            rx.blocking_recv().unwrap(),
            FilterOutcome::Replace("M".into())
        );
        // An answered id of y: TIMEOUT for y, NOT_FOUND for x.
        assert_eq!(
            unsafe { resolve(hy, ids[0], SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_TIMEOUT
        );
        assert_eq!(
            unsafe { resolve(hx, ids[0], SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_NOT_FOUND
        );

        // Toggling y off and on moves it behind x.
        assert_eq!(
            unsafe { vt.set_incoming_filter.unwrap()(hy, false) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { vt.set_incoming_filter.unwrap()(hy, true) },
            SWIMBLE_OK
        );
        let rx = filter_incoming(c, None, "slow");
        // Nobody answers: both steps expire.
        assert_eq!(rx.blocking_recv().unwrap(), FilterOutcome::Pass);
        flush();
        let ids = filter_ids(&testing::fake_log_take());
        assert_eq!(ids.len(), 2);
        // x went first; expired ids are TIMEOUT for their owner only.
        assert_eq!(
            unsafe { resolve(hx, ids[0], SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_TIMEOUT
        );
        assert_eq!(
            unsafe { resolve(hy, ids[0], SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { resolve(hy, ids[1], SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_TIMEOUT
        );
        assert_eq!(
            unsafe { resolve(hx, ids[1], SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_NOT_FOUND
        );

        m.deactivate(x.id).unwrap();
        m.deactivate(y.id).unwrap();
        m.connections.retire(c);
        m.set_focused_connection(None);
        flush();
    }

    #[test]
    fn filters_commands_send_and_cards() {
        let _g = testing::fake_lock();
        let m = manager();
        let prev = m.delegate();
        let d = RecordingDelegate::new();
        m.set_delegate(Some(d.clone()));
        let fake = world();
        let conn = fake.clone() as Arc<dyn HostConnection>;
        let c = m.connections.register(&conn, 1);
        m.set_focused_connection(Some(c));
        flush();
        let caps = SWIMBLE_CAP_CHAT_FILTER | SWIMBLE_CAP_CHAT_WRITE;
        let a = m
            .activate(testing::fake_extension_activation("chat-a", caps))
            .unwrap();
        let b = m
            .activate(testing::fake_extension_activation("chat-b", caps))
            .unwrap();
        let ha = a.attachment().unwrap().instance.as_host_ptr();
        let hb = b.attachment().unwrap().instance.as_host_ptr();
        let vt = vtable().unwrap();
        let resolve = vt.resolve_filter.unwrap();
        flush();
        d.take();
        testing::fake_log_take();

        // --- incoming chain: a replaces, b sees the replacement and passes.
        assert_eq!(
            unsafe { vt.set_incoming_filter.unwrap()(ha, true) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { vt.set_incoming_filter.unwrap()(hb, true) },
            SWIMBLE_OK
        );
        let mut rx = filter_incoming(c, Some(9), "hello");
        flush();
        let log = testing::fake_log_take();
        let ids = filter_ids(&log);
        assert_eq!(ids.len(), 1, "{log:?}");
        let flags = SWIMBLE_TEXTF_INCOMING | SWIMBLE_TEXTF_FILTER;
        assert_eq!(
            log[0],
            format!(
                r#"ev:{}:{}:{}:{flags}:{{"actor":9,"channels":[],"html":"hello","trees":[],"users":[]}}"#,
                SWIMBLE_EV_TEXT_MESSAGE,
                c.raw(),
                ids[0]
            )
        );
        // b may not answer a's request.
        assert_eq!(
            unsafe { resolve(hb, ids[0], SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { resolve(ha, ids[0], SWIMBLE_FILTER_REPLACE, s("HELLO")) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { resolve(ha, ids[0], SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_TIMEOUT
        );
        flush();
        let log = testing::fake_log_take();
        let ids2 = filter_ids(&log);
        assert_eq!(ids2.len(), 1);
        assert!(log[0].contains(r#""html":"HELLO""#), "{log:?}");
        assert!(rx.try_recv().is_err());
        assert_eq!(
            unsafe { resolve(hb, ids2[0], SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_OK
        );
        assert_eq!(
            rx.blocking_recv().unwrap(),
            FilterOutcome::Replace("HELLO".into())
        );

        // --- drop stops the chain at once.
        let rx = filter_incoming(c, None, "spam");
        flush();
        let ids = filter_ids(&testing::fake_log_take());
        assert_eq!(
            unsafe { resolve(ha, ids[0], SWIMBLE_FILTER_DROP, SwimbleStr::EMPTY) },
            SWIMBLE_OK
        );
        assert_eq!(rx.blocking_recv().unwrap(), FilterOutcome::Drop);
        flush();
        assert!(filter_ids(&testing::fake_log_take()).is_empty());

        // --- nobody answers: both budgets run out, default PASS.
        let t0 = Instant::now();
        let rx = filter_incoming(c, None, "slow");
        assert_eq!(rx.blocking_recv().unwrap(), FilterOutcome::Pass);
        assert!(t0.elapsed() >= FILTER_BUDGET * 2, "{:?}", t0.elapsed());
        flush();
        let ids = filter_ids(&testing::fake_log_take());
        assert_eq!(ids.len(), 2);
        assert_eq!(
            unsafe { resolve(hb, ids[1], SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_TIMEOUT
        );

        // --- outgoing: only b filters; actor is the local session.
        assert_eq!(
            unsafe { vt.set_outgoing_filter.unwrap()(hb, true) },
            SWIMBLE_OK
        );
        let rx = filter_outgoing(c, "bye");
        flush();
        let log = testing::fake_log_take();
        let ids = filter_ids(&log);
        assert_eq!(ids.len(), 1);
        let flags = SWIMBLE_TEXTF_OUTGOING | SWIMBLE_TEXTF_FILTER;
        assert!(log[0].contains(&format!(":{flags}:")), "{log:?}");
        assert!(log[0].contains(r#""actor":1"#));
        assert_eq!(
            unsafe { resolve(hb, ids[0], SWIMBLE_FILTER_REPLACE, s("ciao")) },
            SWIMBLE_OK
        );
        assert_eq!(
            rx.blocking_recv().unwrap(),
            FilterOutcome::Replace("ciao".into())
        );
        // Pass-through replace with identical text is a Pass.
        let rx = filter_outgoing(c, "same");
        flush();
        let ids = filter_ids(&testing::fake_log_take());
        assert_eq!(
            unsafe { resolve(hb, ids[0], SWIMBLE_FILTER_REPLACE, s("same")) },
            SWIMBLE_OK
        );
        assert_eq!(rx.blocking_recv().unwrap(), FilterOutcome::Pass);
        // Revoking the capability skips the plugin.
        m.set_grants("chat-b", SWIMBLE_CAP_CHAT_WRITE).unwrap();
        flush();
        let mut rx = filter_outgoing(c, "x");
        assert_eq!(rx.try_recv().unwrap(), FilterOutcome::Pass);
        m.set_grants("chat-b", caps).unwrap();
        flush();
        // Messages of connections the binding does not admit are not offered.
        let rx = filter_outgoing(ConnId(987_654), "x");
        flush();
        assert!(filter_ids(&testing::fake_log_take()).is_empty());
        assert_eq!(rx.blocking_recv().unwrap(), FilterOutcome::Pass);

        // --- commands.
        let reg = vt.register_command.unwrap();
        assert_eq!(
            unsafe {
                reg(
                    ha,
                    s(
                        r#"{"name":"roll","summary":"Roll dice","usage":"/roll 2d6","completions":["1d6"]}"#,
                    ),
                )
            },
            SWIMBLE_OK
        );
        assert_eq!(unsafe { reg(hb, s(r#"{"name":"roll"}"#)) }, SWIMBLE_BUSY);
        assert_eq!(unsafe { reg(hb, s(r#"{"name":"me2"}"#)) }, SWIMBLE_OK);
        assert_eq!(unsafe { reg(ha, s("{")) }, SWIMBLE_INVALID_ARG);
        let names: Vec<_> = commands()
            .into_iter()
            .map(|c| (c.plugin_key, c.name))
            .collect();
        assert_eq!(
            names,
            vec![
                ("chat-b".to_string(), "me2".to_string()),
                ("chat-a".into(), "roll".into())
            ]
        );
        assert!(run_command(c, 3, "/ROLL 2d6"));
        assert!(!run_command(c, 3, "/unknown"));
        assert!(!run_command(c, 3, "roll"));
        assert!(!run_command(ConnId(987_654), 3, "/roll"));
        flush();
        assert_eq!(
            testing::fake_log_take(),
            vec![format!(
                r#"ev:{}:{}:0:0:{{"args":"2d6","channel":3,"name":"roll"}}"#,
                SWIMBLE_EV_CHAT_COMMAND,
                c.raw()
            )]
        );
        assert_eq!(
            unsafe { vt.unregister_command.unwrap()(hb, s("roll")) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { vt.unregister_command.unwrap()(hb, s("/me2")) },
            SWIMBLE_OK
        );
        flush();
        let changed = d
            .take()
            .iter()
            .filter(|c| *c == "chat_commands_changed")
            .count();
        assert_eq!(changed, 3);

        // --- send.
        let send = vt.send_message.unwrap();
        assert_eq!(
            unsafe { send(ha, c.raw(), s(r#"{"channel":3}"#), s("<b>hi</b>")) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { send(ha, c.raw(), s(r#"{"users":[9]}"#), s("psst")) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { send(ha, c.raw(), s(r#"{"channel":0,"tree":true}"#), s("all")) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { send(ha, c.raw(), s(r#"{"channel":3}"#), s("")) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            unsafe { send(ha, c.raw(), s(r#"{"channel":8}"#), s("x")) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { send(ha, 4242, s(r#"{"channel":3}"#), s("x")) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            fake.calls(),
            vec![
                FakeCall::SendTextMessage {
                    target: TextTarget {
                        channels: vec![3],
                        ..Default::default()
                    },
                    html: "<b>hi</b>".into()
                },
                FakeCall::SendTextMessage {
                    target: TextTarget {
                        users: vec![9],
                        ..Default::default()
                    },
                    html: "psst".into()
                },
                FakeCall::SendTextMessage {
                    target: TextTarget {
                        trees: vec![0],
                        ..Default::default()
                    },
                    html: "all".into()
                },
            ]
        );
        fake.update(|s| s.synchronized = false);
        assert_eq!(
            unsafe { send(ha, c.raw(), s(r#"{"channel":3}"#), s("x")) },
            SWIMBLE_BUSY
        );
        fake.update(|s| s.synchronized = true);
        *fake.fail_with.lock() = Some(crate::plugin_host::HostError::Busy);
        assert_eq!(
            unsafe { send(ha, c.raw(), s(r#"{"channel":3}"#), s("x")) },
            SWIMBLE_BUSY
        );
        *fake.fail_with.lock() = None;

        // --- card.
        let card = r#"{"title":"Roll","tree":{"v":"sui/1","root":{"type":"text","text":"6"}}}"#;
        assert_eq!(
            unsafe { vt.post_card.unwrap()(ha, c.raw(), s(card)) },
            SWIMBLE_OK
        );
        flush();
        assert_eq!(
            d.take(),
            vec![format!(
                r#"post_chat_card:{}:chat-a:{{"title":"Roll","tree":{{"root":{{"text":"6","type":"text"}},"v":"sui/1"}}}}"#,
                c.raw()
            )]
        );

        // --- disable a while it owns a pending step: the chain moves on.
        let rx = filter_incoming(c, None, "late");
        flush();
        let ids = filter_ids(&testing::fake_log_take());
        assert_eq!(ids.len(), 1);
        m.deactivate(a.id).unwrap();
        flush();
        let log = testing::fake_log_take();
        let next = filter_ids(&log);
        assert_eq!(next.len(), 1, "{log:?}");
        assert_eq!(
            unsafe { resolve(hb, next[0], SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_OK
        );
        assert_eq!(rx.blocking_recv().unwrap(), FilterOutcome::Pass);
        assert!(commands().iter().all(|c| c.plugin_key != "chat-a"));
        assert_eq!(
            unsafe { resolve(ha, 1, SWIMBLE_FILTER_PASS, SwimbleStr::EMPTY) },
            SWIMBLE_DETACHED
        );

        m.deactivate(b.id).unwrap();
        let mut rx = filter_incoming(c, None, "x");
        assert_eq!(rx.try_recv().unwrap(), FilterOutcome::Pass);
        m.connections.retire(c);
        m.set_focused_connection(None);
        flush();
        m.set_delegate(prev);
    }
}
