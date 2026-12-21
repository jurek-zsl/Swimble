# Plugin host architecture

`plugin_host` loads stock Mumble plugins (legacy positional, API 1.0/1.2)
with Mumble 1.5-compatible behaviour, and offers the optional **Swimble
Extension ABI v1** (`include/swimble_plugin.h`) on top. Swift talks to it only
through `src/plugin_ffi.rs` (uniffi).

All workstreams (A–G) are integrated. `client.rs` registers every connection
as a `HostConnection` and posts `HostEvent`s; `src/plugins.rs` is now only the
thin "Advanced audio → positional plugin" path on top of this host (the old
`native/plugin_host.cpp` is gone). Swift (workstream H) still has to adopt the
new `plugin_ffi` surface.

## Module map

| Module | Status | Responsibility |
|---|---|---|
| `mod.rs` | done | `PluginManager` (singleton `manager()`), `LoadedPlugin`, `HostError`, `Activation`; enable (re-hash + trust check) / disable sequences, event dispatch with binding, routed events, runtime `set_binding`/`set_grants`, `BINDING_CHANGED`, world replay on synthetic rebinds, `post_and_flush`. |
| `mumble_ffi.rs` | done, frozen | `#[repr(C)]` mirror of `native/MumblePlugin.h`: enums, `MumbleAPI_v_1_0_x`/`_v_1_2_x`, every plugin export type. Layout-tested against the header. |
| `ids.rs` | done | Never-reused plugin ids. |
| `curator.rs` | done | `malloc`'d API results, `freeMemory`, leak reports. |
| `dispatcher.rs` | done | The `swimble-plugin-main` thread, `post`, `call_api` (inline on main, 800 ms timeout elsewhere; `CallError::{Timeout, Panicked}`). |
| `connections.rs` | done, frozen | `HostConnection` trait (only way to touch a live connection), snapshots, `ConnectionRegistry`. |
| `events.rs` | done, frozen | `HostEvent`, two-lane `EventSink` (reliable unbounded + droppable bounded, merged in posting order), `post_rt` for audio threads. |
| `binding.rs` | done | Pure binding state machine (BoundConnection / AllConnections), runtime `set_policy`, `Delivery::Replay`. |
| `bridge.rs` | done | Internal Swift ↔ Rust media bridge (`include/swimble_bridge.h`): video table install, capture frame delivery. |
| `records.rs` | done | `plugins.json` store, atomic save, legacy-path migration. |
| `host_mirror.rs` | done | Lock-free copies of Swift-owned values. |
| `keycodes.rs` | done | `kVK_*` → `MUMBLE_KC_*`. |
| `loader.rs` | done | `dlopen` once per realpath+inode (replaced-on-disk detection), `classify` (Mumble symbol rules, positional all-or-nothing), Mach-O/ELF arch check, `read_info` (metadata, no init). Only a trusted enable opens a library. |
| `api_v1.rs` | done | Negotiation, both tables, all 38 entry points with exact error codes; `validate_plugin_data` shared with `swimble.net`. Write-backs are optimistic (mirror + delegate). |
| `bundle.rs` | done | `.mumble_plugin` manifest + `<swimble>` block, zip-safe install with owner markers (never loads the library), `installed_dir`/`remove_installed`, Mumble-folder scan. |
| `positional.rs` | done | Poller on plugin-main (modern + legacy sources), lock-free publish/read, context/identity on change. |
| `audio_hooks.rs` | done | Audio hooks for the bound connection with a per-plugin time budget. |
| `legacy.rs` | done | `getMumblePlugin`/`getMumblePlugin2` through `native/legacy_plugin.cpp`. Enabled from the plugin list via `PluginManager::enable` (legacy entries, positional only) or path-loaded via `crate::plugins`. |
| `ext/abi.rs` | done, frozen | `#[repr(C)]` mirror of `swimble_plugin.h`. Layout-tested. |
| `ext/mod.rs` | done | `HostInstance`, `get_service`/`release`/`log`, buffers, `ffi_status`/`ffi_status_cap`/`ffi_status_buf`, `try_attach`/`detach`, `OwnedEvent`, `lifecycle_event`, `binding_changed_event`, `server_action_result_event`. |
| `ext/ui_tree.rs` | done | `sui/1` model, validator, patching, slot names (`include/sui-1.md`). |
| `ext/services/*.rs` | done | One file per service (core, connections, net, permissions, storage, settings, timers, ui, prompts, notify, overlay, shortcuts, chat, server_actions, video, capture, audio); each documents its contract and host-side hooks. `PluginManager` calls `stop_services` on disable and on `mumble_init` failure. |
| `testing.rs` | done | `FakeConnection`, fake plugin exports, `RecordingDelegate`, C layout/constant comparison, clang-AST signature comparison, header compile checks. |
| `../plugin_ffi.rs` | done | `PluginManagerFfi` (lifecycle methods `async`), `PluginUiDelegate`, `PluginInfo`, `ChatCommand`, `UiTree`, `PluginError`. Bootstrap auto-load + Mumble-folder scan, install-as-update (keeps the record and user decisions, deletes the old version), remove deletes installed files, `PluginInfo.error`/`signing`. Swift side (WS H) not done. |

## Threading model

* **plugin-main** (`dispatcher::plugin_main()`, thread `swimble-plugin-main`)
  plays the role of Mumble's Qt main thread. *Every* call into a plugin
  happens here: enable/disable sequences, all Mumble callbacks, extension
  events, `on_detach`. Exceptions: audio hooks (audio thread), capture
  sinks (capture threads), both documented in their modules, and the update
  check (`mumble_hasUpdate`/`mumble_getUpdateDownloadURL`, one short-lived
  thread per plugin as in Mumble; at most one per plugin at a time, never
  after shutdown began, and `deactivate` waits up to 2 s for a call in
  progress; see `plugin_ffi::check_updates_with`).
* **Mumble API calls** from plugins: on plugin-main they run inline
  (re-entrancy from callbacks works); from other threads they go through
  `call_api` and wait at most 800 ms (`MUMBLE_EC_API_REQUEST_TIMEOUT`). Use
  `api_v1::run_api`.
* **Extension service calls** may come from any thread and must never
  block: they read lock-free state, enqueue work, or return a request id and
  answer with an event later.
* **Producers** (`client.rs`, Swift via `plugin_ffi`, services) post
  `HostEvent`s to `manager().events` *after* releasing their locks. Posting
  never blocks; the sink schedules one `pump_events` job on plugin-main per
  batch. Reliable events (lifecycle, focus, add/remove/enter/exit, plugin
  data, chat, routed results) are never dropped; on overflow of the droppable
  lane (talking/user/channel/transmission state) its oldest event is dropped
  and counted. `EventSink::post_rt` (no locks, no allocation) is for audio
  threads but has no producer yet, so no tick thread runs; a producer must
  have something call `take_rt_pending` to turn those posts into drains.
* **Lifecycle from Swift**: `enable`/`disable`/`install`/`remove`/`bootstrap`
  are `async` in uniffi and run on a helper thread; binding/grant changes are
  posted to plugin-main. Nothing blocks the MainActor.
* **Teardown**: a connection posts `ServerDisconnected` with
  `post_and_flush` and awaits the returned oneshot with a 1 s
  `tokio::time::timeout` before retiring its id. Never block a tokio worker or
  the MainActor on plugin-main.
* **Swift delegate** calls happen on plugin-main or service threads with no
  host lock held (`PluginManager::delegate()` clones the `Arc` out first).
  Swift hops to the MainActor itself.

## Ownership and lifetime

* Libraries are opened with `RTLD_NODELETE` and **never closed**. Disabling
  runs the shutdown sequence; re-enabling gets a **new plugin id**.
* `LoadedPlugin` is `Arc`-shared; it is in the manager's map from just before
  `mumble_init` until the end of `mumble_shutdown`.
* The registry holds `Weak<dyn HostConnection>`; plugins can never keep a
  connection alive. Connection ids start at 0 and are never reused.
* Memory handed to plugins via the Mumble API comes from `manager().curator`
  (`libc::malloc`), keyed by pointer, tagged with plugin id and API function.
  Leaks are reported on disable and intentionally not freed.
* `HostInstance` (the `SwimbleHostV1` each extension plugin gets) is leaked
  and valid forever; after detach all calls return `SWIMBLE_DETACHED`.
  `const void *host` is converted back with `ext::instance_from_host`, which
  only accepts registered addresses (lock-free `ArcSwap` set).
* `SwimbleBuf` results are allocated by `ext::write_buf` and freed by
  `host->release` (which also works after detach); double/unknown releases
  are ignored and the allocation size comes from the host's own table, never
  from the plugin-visible `token`. Entry points with a `SwimbleBuf` out
  parameter use `ext::ffi_status_buf`, which zeroes it on every error.
* `SwimbleEvent.json` is NUL-terminated (`len` excludes the NUL); build
  events with `ext::OwnedEvent::new`.

## Invariants

1. Every `extern "C"` entry point is wrapped in `catch_unwind`
   (`api_v1::guard`, `ext::ffi_status*`); no `unwrap()` on FFI paths.
2. No host lock is held while calling into a plugin or the Swift delegate.
   (Binding deliveries are computed under the binding lock, which is dropped
   before callbacks run; the attachment is taken out of `LoadedPlugin.ext` in
   its own statement before services stop and `on_detach` runs — edition 2021
   keeps `if let` scrutinee temporaries alive for the whole block.)
3. Mumble error codes are exact (plan §1.3). Use `HostError::to_mumble()` and
   `PluginManager::resolve_connection` / `resolve_synced_connection` (codes 5
   and 11) instead of ad-hoc checks.
4. Bound plugins see exactly one connection: event delivery and connection
   resolution both go through `Binding::admits`.
5. Enable re-hashes the library and fails with `HostError::TrustRequired`
   (`PluginError::TrustRequired(sha256)`) unless `trusted_sha256` matches.
   Enable order: `setMumbleInfo({1,5,0},{1,2,0},{1,0,0})` → `getAPIVersion`
   → `registerAPIFunctions` → bind-before-init → `swimble_plugin_attach` (if
   allowed) → `mumble_init` → `deactivateFeatures(POSITIONAL)` if positional is
   off. Disable order: positional stop → `mumble_shutdown` → remove →
   extension cleanup → `on_detach` → leak report.
6. Code compiles on Linux and macOS; macOS-only bits are `cfg`-gated; tests
   use `.so` on Linux and `.dylib` on macOS.
7. Frozen files (`include/swimble_plugin.h`, `ext/abi.rs`, `mumble_ffi.rs`,
   `connections.rs`, `events.rs`) change only additively and only through the
   coordinator; the C layout tests must stay green.

## Parallel work split

*(Historical: all of A–G are done and integrated; H — Swift — remains.)*

Each workstream owns the listed files exclusively. Shared files (`mod.rs`,
`dispatcher.rs`, `curator.rs`, `ids.rs`, `binding.rs`, `records.rs`,
`host_mirror.rs`, `keycodes.rs`, `ext/ui_tree.rs`, `testing.rs`, the frozen
files) are changed only by the coordinator; ask for additions instead of
editing them.

| WS | Owner files | Implements | Depends on (already available) |
|---|---|---|---|
| **A. Loader & bundles** | `loader.rs`, `bundle.rs`, `legacy.rs`, new `native/legacy_plugin.cpp`, `tests/fixtures/*plugin*.c` | `loader::{open, resolve, check_architecture, read_info}`, `bundle::{parse_manifest, select_library, install, scan_mumble_plugin_dirs}`, `legacy::load` | `PluginSymbols`, `PluginKind`, `Library`, `ProbeInfo`, `Manifest*`, `Installed`, `PluginRecord`, `records::sha256_file` |
| **B. Mumble API** | `api_v1.rs`, `tests/plugin_api.rs` | The 35 stubbed entry points with exact error codes | `manager()`, `resolve_*connection`, `curator`, `mirror`, `HostConnection`, `delegate()` (`apply_setting`, `post_chat_line`, `play_sample`), `ext::services::net::charge` |
| **C. Client integration** | `client.rs`, `framing.rs`, `state.rs` | `impl HostConnection` for the per-connection client state; `ConnectionRegistry::register/retire` tied to the generation counter; `HostEvent` posting at sync/ChannelState/UserState/UserRemove/talking/teardown with Mumble's initial-sync order; plugin-data type 26 send/receive; server cert SHA-1 hex; server version; blob-fetched flags; `post_and_flush` on teardown | `HostConnection`, `ConnSnapshot`, `ServerAction`, `TextTarget`, `HostEvent`, `EventSink::post`, `ext::services::chat::{filter_incoming, filter_outgoing}` |
| **D. Positional & audio** | `positional.rs`, `audio_hooks.rs`, `audio_mixer.rs`, `audio_io.rs`, removal of `plugins.rs`/`plugin_host.cpp` modern path | Poller, three-phase render, audio hooks with budget, own audio thread | `PluginSymbols`, `LoadedPlugin`, `positional::{publish, current}`, `ext::services::audio::{mix_local, mix_transmitted}` |
| **E. Extension core** | `ext/mod.rs` (`to_swimble_event`), `ext/services/{core,connections,net,permissions,storage,settings,timers}.rs` | Those vtables + host-side hooks | `ffi_status*`, `write_buf`, `HostInstance`, `records::default_data_dir`, delegate (`keychain_*`, `settings_schema_changed`) |
| **F. Extension UI & chat** | `ext/services/{ui,prompts,notify,overlay,shortcuts,chat,server_actions}.rs` | Those vtables + hooks (`ui::ui_event`, `prompts::prompt_result`, `chat::*`, ...) | `ui_tree::*`, delegate (`ui_tree_changed`, `open_window`, `show_prompt`, `post_chat_card`, `shortcuts_changed`, `plugin_action_attributed`), `HostConnection::{send_text_message, perform_server_action}` |
| **G. Media** | `ext/services/{video,capture,audio}.rs`, Swift side of `include/swimble_bridge.h` | Surfaces, capture sinks, audio sources | delegate (`surface_*`, `capture_*`, `set_capture_chip`), `bridge::video_bridge()`, `capture::{deliver_video, deliver_audio, end_stream, set_devices}` |
| **H. Swift & FFI** | `plugin_ffi.rs` (bodies only; signatures frozen), `MacClient/Sources/Plugins/*` | `bootstrap` auto-load, install flow, trust dialog, Plugins tab, `PluginUiDelegate` implementation | Everything in `plugin_ffi.rs` |

## Interface contracts (summary)

* `trait HostConnection` (`connections.rs`): `snapshot`, `send_plugin_data`,
  `send_text_message`, `request_user_move`, `set_self_mute`, `set_self_deaf`,
  `set_comment`, `perform_server_action(plugin, request, action)` (must later
  post exactly one `HostEvent::ServerActionResult`), `set_tokens`,
  `set_plugin_context`. Non-blocking, any thread. Size limits are enforced by
  callers (API/net service), not by the implementation.
* `HostEvent` (`events.rs`): Mumble callback events plus extension-only typed
  events, each tagged with its `ConnId`. Lifecycle events
  (`ServerConnected/Synchronized/Disconnected`, `FocusChanged`) are routed
  through each plugin's `Binding`; routed events (`ServerActionResult`) go to
  their `target_plugin()` only; everything else is filtered with
  `Binding::admits`. Chat filters (`chat::filter_incoming/_outgoing`) return a
  `oneshot::Receiver` to await, never a blocking result.
* Service module shape: `NAME`, `VERSION`, `vtable() -> Option<&'static T>`;
  entry points `unsafe extern "C" fn(host: *const c_void, ...) -> i32`
  wrapped in `ext::ffi_status_cap(host, CAP, |inst| ...)` (or
  `ext::ffi_status_buf` for `SwimbleBuf` outputs).
* Extension events are produced by `ext::to_swimble_event(&HostEvent)` and
  `ext::lifecycle_event(Delivery)`; payload JSON per the table in
  `swimble_plugin.h`.
* `PluginUiDelegate` (`plugin_ffi.rs`): the only way Rust reaches Swift UI,
  Keychain, SoundManager, code-signing checks and capture.

## Tests

`cargo test --lib plugin_host` runs everything here, including the C layout,
constant and header compile tests (need `cc`/`c++`) and the signature tests
(need `clang`; skipped with a notice when it is missing). Tests that use the fake plugin exports or the global
manager hold `testing::fake_lock()`.

Integration tests (C fixtures compiled with `cc`/`c++` at test time):
`tests/plugin_api.rs` (every Mumble API function through a real plugin),
`tests/ext_core.rs`, `tests/extension_ui.rs`, `tests/media_services.rs`
(extension services), and against the local Murmur on 127.0.0.1:64738
`tests/plugin_data_murmur.rs` (event order, plugin data, server actions with
the fake plugin) and `tests/plugin_e2e_murmur.rs` (the full production path:
`plugins.json` → trust → `loader` → `PluginManager::enable` → two real
`MumbleClient`s → `sendData` round trip). The Murmur tests skip with a notice
when the server is unreachable or ignores the client; run Murmur with
`autobanAttempts=0` so repeated test connections from 127.0.0.1 are not banned.
