# Writing plugins for Swimble

Swimble loads **stock Mumble plugins** and adds an optional extension layer, the **Swimble Extension ABI v1**. One plugin binary can use both. In stock Mumble it behaves as an ordinary Mumble plugin. In Swimble it can also add native settings pages, windows, menus, HUD items, chat commands, audio sources, video surfaces and more.

This guide is for plugin authors. Contents:

1. [Overview and security model](#1-overview-and-security-model)
2. [Mumble compatibility](#2-mumble-compatibility)
3. [Swimble Extension ABI v1](#3-swimble-extension-abi-v1)
4. [The manifest `<swimble>` block](#4-the-manifest-swimble-block)
5. [Rust SDK](#5-rust-sdk)
6. [Recipe: one universal `.mumble_plugin`](#6-recipe-one-universal-mumble_plugin)

Reference files:

| File | What it is |
|---|---|
| [`rust-core/include/swimble_plugin.h`](rust-core/include/swimble_plugin.h) | The Extension ABI v1 (MIT, C11). **The source of truth.** If this guide and the header disagree, the header wins. |
| [`rust-core/include/sui-1.md`](rust-core/include/sui-1.md) | The `sui/1` declarative UI schema. |
| [`rust-core/native/MumblePlugin.h`](rust-core/native/MumblePlugin.h) | Mumble's plugin header (API 1.0/1.2), unchanged from upstream. |
| [`rust-core/sdk/`](rust-core/sdk/README.md) | The Rust SDK (`swimble-plugin-sys`, `swimble-plugin`). |
| [`rust-core/src/plugin_host/ARCHITECTURE.md`](rust-core/src/plugin_host/ARCHITECTURE.md) | How the host is built, for people working on Swimble itself. |

---

## 1. Overview and security model

A plugin is a shared library (`.dylib` on macOS, `.so` on Linux). It is installed either as a plain library or inside a `.mumble_plugin` bundle, which is a zip containing a `manifest.xml`. Swimble sorts every library into one of these kinds, using the same symbol rules as Mumble:

| Kind | How it is recognised | What it can do |
|---|---|---|
| **Legacy** | Exports `getMumblePlugin` (optionally `getMumblePlugin2`) and not the modern mandatory set. | Positional audio only. |
| **Modern** | Exports the six mandatory Mumble API functions (`mumble_init`, `mumble_shutdown`, `mumble_getName`, `mumble_getAPIVersion`, `mumble_registerAPIFunctions`, `mumble_releaseResource`). | The full Mumble plugin API 1.0/1.2: callbacks, the 38 API functions, positional audio, audio hooks, plugin data. |
| **Extension** | Modern, and also exports `swimble_plugin_abi_version` and `swimble_plugin_attach`. | All of the above, plus the Swimble services in [§3](#3-swimble-extension-abi-v1). |

### Be honest with your users: plugins are not sandboxed

These properties follow from loading native code into the app. Neither Swimble nor a plugin can change them.

- **In-process, unsandboxed.** A plugin runs inside the Swimble process with all of Swimble's privileges. A crash in a plugin, or in any library it loads, crashes Swimble. A plugin can read any memory and call any system API Swimble can.
- **Grants are UX, not a security boundary.** The `SWIMBLE_CAP_*` capabilities decide which *Swimble services* answer a plugin. A service whose capability is not granted returns `SWIMBLE_DENIED`. They let well-behaved plugins ask for consent and let users switch features off. They do **not** stop a malicious plugin, which can simply call macOS APIs directly. The trust sheet and the Plugins settings tab both say this ("Plugins run inside Swimble with full privileges; permissions are a courtesy, not a sandbox.").
- **Inherited TCC permissions and Keychain access.** A plugin inherits whatever the user granted *Swimble*: microphone, Input Monitoring/Accessibility (global shortcuts), and the Keychain items Swimble can read. Camera and screen-recording prompts triggered by a plugin name **Swimble**, not the plugin. `swimble.settings` secrets live in the Keychain and are **not isolated between plugins**.
- **Trust is per hash.** Enabling a plugin for the first time, or after its file changed, fails with `TrustRequired` until the user confirms the trust sheet. The sheet shows the path, SHA-256, code-signing identity and requested capabilities. Swimble re-hashes the library on every enable.
- **Plugins are never unloaded.** Libraries are opened with `RTLD_NODELETE` and never `dlclose`d, because images that contain Objective-C or WebRTC code cannot be unloaded safely. *Disable* runs the shutdown sequence, and the code stays mapped. Re-enabling runs `mumble_init` again with a **new plugin id**.
  - **Consequence:** stop every thread, timer and callback you started in `mumble_shutdown`. Anything you leave running keeps running in a disabled plugin. By the time `on_detach` runs, host calls already return `SWIMBLE_DETACHED`, so use it only to free your own state.
  - **Global state is not reset** between disable and enable. Re-initialise it in `mumble_init`.
- **Updating needs a restart to be clean.** Installing a new version extracts it to a new `<slug>/<version>/` folder and disables the running instance. The update keeps the user's settings, grants and enabled state, but the new library has a new hash, so the plugin does not run again until the user confirms the trust sheet for it; only then is it re-enabled from the new files. The **old image stays mapped** for the rest of the process. If you reinstall *the same version* while it is loaded, enabling it reports "restart Swimble", because the dynamic linker would hand back the old image. Tell users to restart Swimble after an update.
- **Intel-only plugins do not load in native arm64 Swimble.** Release builds of Swimble are universal and run natively on Apple Silicon. Official Mumble for macOS up to 1.5 is x86_64-only, so many existing third-party plugins contain no arm64 code. Swimble inspects the Mach-O slices before loading and reports "Intel-only plugin cannot load in native arm64 Swimble" instead of an opaque `dlopen` error. **Ship universal binaries** (`lipo -create`).
- **Safe mode.** Holding **Option** while Swimble launches skips auto-loading of enabled plugins.

---

## 2. Mumble compatibility

Swimble reproduces the observable behaviour of Mumble 1.5's plugin manager. A plugin written for Mumble should not need changes, apart from the documented deviations [below](#documented-deviations-from-mumble).

### Versions

- Swimble presents itself as **Mumble 1.5.0 with plugin API 1.2.0**. `mumble_setMumbleInfo` receives `({1,5,0}, {1,2,0}, {1,0,0})`: Mumble version, host API version, minimum expected API version.
- API negotiation uses the version returned by `mumble_getAPIVersion`:
  - `[1.0, 1.2)` gets the `MumbleAPI_v_1_0_x` table.
  - `[1.2, 1.3)` gets `MumbleAPI_v_1_2_x`.
  - Anything else, including 1.3 and later, is rejected and the plugin is not loaded.
- The Mumble API **cannot be extended**: only the 1.0 and 1.2 structs exist. Everything Swimble adds comes through the extension exports instead.

### Enable and disable sequences

Enable runs on the plugin-main thread. Steps 1–3, 6 and 7 are exactly Mumble's; steps 4 and 5 are Swimble additions.

1. `mumble_setMumbleInfo({1,5,0}, {1,2,0}, {1,0,0})`
2. `mumble_getAPIVersion()`, then negotiation as above.
3. `mumble_registerAPIFunctions(&api)`
4. *Bind before init:* if a window is already synchronized, the plugin is bound to the focused synchronized connection (else the first synchronized one). Inside `mumble_init`, `getActiveServerConnection` therefore already returns the right connection.
5. *Swimble only:* `swimble_plugin_abi_version()` and `swimble_plugin_attach(host, &plugin)`. See [the handshake](#handshake) for when this happens.
6. `mumble_init(id)`. If it does not return `MUMBLE_STATUS_OK`, the plugin is not loaded, and everything it published through Swimble services is withdrawn.
7. `mumble_deactivateFeatures(MUMBLE_FEATURE_POSITIONAL)` if the user switched positional audio off for this plugin and the plugin declares `MUMBLE_FEATURE_POSITIONAL` in `mumble_getFeatures`.

Disable:

1. Audio hooks are quiesced: no hook runs during or after shutdown.
2. `shutdownPositionalData`, if linked.
3. `mumble_shutdown()`
4. Swimble services are cleaned up: trees, shortcuts, prompts, chat hooks, timers, surfaces, capture streams, audio sources and pending permission requests.
5. `on_detach`
6. Leak report. Unfreed API memory is logged and intentionally not freed.

### Error codes and upstream quirks kept

Error codes match Mumble exactly:

| Condition | Code |
|---|---|
| Unknown plugin id (every function except `freeMemory`) | `MUMBLE_EC_INVALID_PLUGIN_ID` (9) |
| Dead or unbound connection | `MUMBLE_EC_CONNECTION_NOT_FOUND` (5) |
| Connection not synchronized | `MUMBLE_EC_CONNECTION_UNSYNCHRONIZED` (11) |
| Comment/description blob not fetched yet | `MUMBLE_EC_UNSYNCHRONIZED_BLOB` (13) |
| `sendData` payload over 1000 B | `MUMBLE_EC_DATA_TOO_BIG` (17) |
| `sendData` data id over 100 B | `MUMBLE_EC_DATA_ID_TOO_LONG` (18) |
| `sendData` with any unknown receiver | `MUMBLE_EC_USER_NOT_FOUND` (3); nothing is sent |
| `sendData` to a server older than 1.4 | `MUMBLE_EC_OPERATION_UNSUPPORTED_BY_SERVER` (20) |
| API call from a non-main thread not started within 800 ms | `MUMBLE_EC_API_REQUEST_TIMEOUT` |

Upstream quirks Swimble keeps:

- `setMumbleSetting_int` always returns `MUMBLE_EC_WRONG_SETTINGS_TYPE`.
- There are no bool or string setting keys. An unknown key returns `UNKNOWN_SETTINGS_KEY`, and a key of another type returns `WRONG_SETTINGS_TYPE`.
- Name lookups (`findUserByName`, `findChannelByName`) are exact and case-sensitive.
- `getAllUsers` includes the local user, and `getAllChannels` includes the root channel.
- `requestUserMove`:
  - does nothing if the user is already in the channel;
  - otherwise sends the password as an access token.
- `requestLocalMute` on yourself returns `MUMBLE_EC_INVALID_MUTE_TARGET`.
- The microphone-activation override is one global flag.
- `log` posts `<b>Plugin name:</b> message` (escaped) as a plugin line in the chat of the caller's active connection.
- `playSample` plays through Swimble's sound manager.
- Self mute/deaf, transmission-mode and local-mute requests are written back to the Swift UI. They are also applied immediately to the host's mirror, so a read right after a write sees the new value.
- `freeMemory` on an unknown pointer returns `MUMBLE_EC_POINTER_NOT_FOUND`.
- Plugin data on the wire: 1000 B per message, 100 B data id, and Murmur's budget of 4 msg/s (burst 15) per client, **shared by all plugins**.
  - `mumble_onReceiveData` return values are ignored, as upstream.
  - Messages without a sender, data or data id, or from an unknown sender, are dropped.
- Positional audio:
  - `initPositionalData` is called every 1 s until it returns `MUMBLE_PDEC_OK`; `MUMBLE_PDEC_ERROR_PERM` stops retrying.
  - While linked, `fetchPositionalData` is called every 20 ms.
  - Only one plugin is linked at a time; plugins are tried in enable order.
  - `UserState` plugin context and identity are sent only when they change.
  - The positional functions follow Mumble's all-or-nothing rule: either all three are exported or none is used.
- Initial sync order matches Mumble: `onChannelAdded`, `onUserAdded` and `onChannelEntered` arrive before `onServerSynchronized`.

### Multi-window model: BoundConnection

Mumble has one server connection. Swimble has **one connection per window**, and each window may be connected to a different server. Connection ids (`mumble_connection_t`) start at 0, one per connect, and are **never reused**.

So that stock plugins keep working, each plugin has a **binding**.

**BoundConnection** (the default; every stock plugin uses it):

- **One connection.** The plugin sees exactly one connection. Callbacks for other windows are not delivered, and API calls with their ids return `MUMBLE_EC_CONNECTION_NOT_FOUND` (5).
- **Choosing it.**
  - Before `mumble_init`, the plugin binds to the focused synchronized connection, else the first synchronized one.
  - While unbound, the first connection that connects is bound. The plugin then gets that connection's complete initial-sync callbacks.
- **Rebind when the bound connection is lost.** The plugin receives:
  1. `onServerDisconnected(old)`.
  2. A rebind to the focused synchronized connection (else the first synchronized, else the first connected).
  3. A synthetic `onServerConnected(new)`.
  4. If that connection is already synchronized:
     - a **replay** of its world from the current state: `onChannelAdded` for every channel, then `onUserAdded` and `onChannelEntered(prev = -1)` for every user;
     - then `onServerSynchronized(new)`.

  The plugin ends up in the same state as after a real Mumble connect.
- **"Use ‹plugin› in This Window"** (Plugins menu ▸ Use in This Window, or the plugin's row in Settings ▸ Plugins) rebinds explicitly, with the same synthetic sequence.
- **Follow focus** (optional, off by default) rebinds whenever the focused window changes.
- Extension plugins additionally receive `SWIMBLE_EV_BINDING_CHANGED`, and can ask for a rebind with `connections->request_bind` (the user confirms).

**AllConnections** is available only to extension plugins granted `SWIMBLE_CAP_MULTI_CONNECTION`:

- Every lifecycle callback and event passes through for every connection, tagged with its id.
- The "active" connection is the focused one, else the first live one. It is the one used for `getActiveServerConnection`, audio hooks and the positional context.
- Without the grant, the policy is downgraded to BoundConnection.

### Documented deviations from Mumble

Each item below was checked against the host code.

1. **All callbacks run on `swimble-plugin-main`.** Every call into a plugin happens on one dedicated host thread: lifecycle, every Mumble callback including `onServerConnected`/`onServerDisconnected`/`onServerSynchronized`, extension events, `on_detach`. The only exception is the update check (`mumble_hasUpdate`/`mumble_getUpdateDownloadURL`, see deviation 5). This thread plays the role of Mumble's Qt main thread, but it is **not** the macOS main thread.
   - Do not touch AppKit from callbacks.
   - Do not block: one slow plugin delays callbacks for every plugin.
   - Lifecycle callbacks are delivered asynchronously after the network event. On teardown a connection waits **at most 1 s** for its `onServerDisconnected` to be delivered, then retires the id.
   - Exceptions: audio hooks run on the audio thread, and capture sinks on capture threads.
2. **Mumble API calls from other threads have a deadline.** On plugin-main, API calls run inline, so re-entrant calls from callbacks work. From any other thread the call is queued to plugin-main and must *start* within 800 ms, otherwise it fails with `MUMBLE_EC_API_REQUEST_TIMEOUT`. A call that has started always completes.
3. **Audio hooks:** `onAudioInput`, `onAudioSourceFetched` and `onAudioOutputAboutToPlay`.
   - **Bound connection only.** They run only for audio of the plugin's bound (active) connection, never for other windows, even under AllConnections.
   - **Time budget.** Each plugin gets **2 ms per audio frame**. A plugin that exceeds it **50 times in a row** is **bypassed** until it is re-enabled. Capture and render are counted separately.
   - **User switch.** Audio hooks can be switched off per plugin in Settings.
   - **Threading.** Calls run on the audio worker thread outside the mixer lock, in enable order, serialized per hook type. `sampleCount` is frames per channel, as in Mumble.
4. **Keyboard events are opt-in.** `mumble_onKeyEvent` is delivered only after the user turns on the plugin's keyboard switch (off by default).
   - Keys come from a monitor on Swimble's own windows. Nothing is observed while another app is active.
   - Codes are `MUMBLE_KC_*` derived the way Qt on macOS reports them: Command → `CONTROL`, Control → `META`. Keys without a Mumble code are not delivered.
   - Prefer `swimble.shortcuts` in Swimble.
5. **The update check runs only for running plugins.** Like Mumble, Swimble calls `mumble_hasUpdate` and, when it returns `true`, `mumble_getUpdateDownloadURL`, then offers to download and install the update. The differences:
   - **When.** Once at launch, after the plugins loaded (Settings ▸ Plugins ▸ "Check for plugin updates at launch", on by default; never in safe mode), and on demand (Plugins ▸ Check for Plugin Updates…, or Check Now in Settings).
   - **Which plugins.** Only modern plugins that are enabled and loaded, export both functions, and were installed by Swimble from a `.mumble_plugin` bundle (libraries added by path or found in Mumble's folders cannot be replaced in place, so they are not asked). Mumble also asks plugins that are not enabled; Swimble never `dlopen`s a disabled or untrusted library, so it cannot.
   - **Threading.** As in Mumble, the two functions are called on a background thread, **not** on `swimble-plugin-main`, so they may run at the same time as your other callbacks (the one exception to deviation 1). There is a **10 s deadline** for the whole check; a plugin that has not answered by then is skipped. At most one check per plugin runs at a time: while an earlier call is still blocked, the plugin is not asked again. Neither function is called once shutdown has begun, and `mumble_shutdown` waits up to 2 s for a call in progress. Answer quickly; a network check inside `mumble_hasUpdate` is allowed but counts against the deadline.
   - **The URL must be `https://`** (at most 2048 bytes, with a host). Other URLs are ignored. Redirects must stay on `https://`, the server must answer HTTP 200 and the download may be at most 512 MB.
   - **The download must be a newer `.mumble_plugin` of the same plugin.** Its `manifest.xml` must have the same `<name>` as the installed bundle and a `<version>` newer than the installed one; bare libraries, other plugins, and the same or an older version are refused. As with every install, no code from the download runs before the user trusts it.
   - **Trust and restart.** The new library has a new hash, so the user confirms the trust sheet again before it runs (also at the next launch, if Swimble was quit first), and the old image stays mapped until Swimble restarts (see [the security model](#be-honest-with-your-users-plugins-are-not-sandboxed)).
   - **Dialog.** The user picks the updates to install (all are checked by default). "Install plugin updates automatically" (off by default) skips the dialog, like Mumble's "automatically download and install plugin updates".

   A bundle's `<swimble><update url>` is recorded but not fetched.
6. **Per-plugin switches.** Users can turn off positional audio (`deactivateFeatures(POSITIONAL)`), audio hooks, keyboard and the extension, per plugin.
7. **Multi-window binding**, described [above](#multi-window-model-boundconnection). Mumble has only one connection.
8. **`sendData` data ids must be UTF-8** (else `MUMBLE_EC_GENERIC_ERROR`). Like Mumble, `sendData` is never refused locally for rate reasons. It is counted against Swimble's estimate of the shared Murmur budget, which `swimble.net` uses.
9. **Legacy plugins** (`getMumblePlugin`/`getMumblePlugin2`) are driven through a small C++ shim and are positional-only. They have little practical value on macOS. The realistic positional case is a modern "link" plugin.

### Installing

Users install plugins in any of these ways:

- **Plugins ▸ Install Plugin…** in the menu bar, or the **Install Plugin…** button in Settings ▸ Plugins.
- **Dragging** a `.mumble_plugin` (or a library) onto a server window, including its chat area.
- **"Found in Mumble."** Swimble scans Mumble's own plugin folders (`~/Library/Application Support/Mumble/Mumble/Plugins` and `~/Library/Application Support/Mumble/Plugins`) read-only and non-recursively, and lists what it finds there. Those plugins are used in place, never copied, and are never auto-enabled; enabling one asks for trust first.

What installation does:

- **Bundles** (`.mumble_plugin`) follow Mumble's rules:
  - `<bundle version="1.0.0">`, with `<plugin os=".." arch="..">path</plugin>` entries under `<assets>`.
  - The library is chosen for `os="macos"` (`"linux"` on Linux) in the arch order universal → native → x86_64. Arch synonyms such as `x64`/`amd64` and `aarch64` are accepted, case-insensitively.
  - A zip without `manifest.xml` is accepted if it contains exactly one library for this platform.
  - Every regular file in the zip is extracted. Unsafe paths and symlinks reject the whole bundle. Limits: 256 MiB uncompressed, 10 000 entries, 1 MiB manifest.
- **Destination.** Files go to `~/Library/Application Support/Swimble/Plugins/<slug>/<version>/`. The slug comes from `<name>` (else the library's file name), the version from `<version>` (else `0.0.0`; the list then shows `mumble_getVersion` once the plugin was enabled). Without a `<name>`, a library with the same file name counts as a new version of the installed one, so give your bundle a `<name>` and a `<version>`.
- **Checks.** `<swimble>` component hashes and the library's architecture are verified. **Installing never loads the library**, so none of its code runs, static constructors included, until the user trusts its hash. The first trusted enable opens it, checks its exports, and reads name/version/author/description/features before calling `mumble_init`; a library that is not a plugin is rejected there. Until then the trust sheet shows the manifest's `<name>` and `<version>` (else the file name).
- **Plain libraries** are copied the same way.
- **Result.** A first install is listed disabled and untrusted. An update over an existing plugin keeps its settings, grants and enabled state, but stays off until the user trusts the new hash (see [§1](#1-overview-and-security-model)). Enabled plugins are loaded automatically at the next launch.

---

## 3. Swimble Extension ABI v1

Everything below is defined in [`swimble_plugin.h`](rust-core/include/swimble_plugin.h). The header is self-contained and compiles with or without `MumblePlugin.h`, in C11 and C++. Opaque Apple types (`CVPixelBufferRef`) cross as `void *`, so it also compiles on Linux.

### Handshake

The extension adds two optional exports:

```c
uint32_t         swimble_plugin_abi_version(void);   // return SWIMBLE_EXT_ABI_VERSION; pure, no side effects
swimble_status_t swimble_plugin_attach(const SwimbleHostV1 *host, SwimblePluginV1 *out);
```

Mumble looks plugin functions up by fixed names and never lists a library's exports, so **stock Mumble never sees these two symbols**.

Swimble calls `attach` on plugin-main, after `registerAPIFunctions` and **before** `mumble_init`, but only if all of these hold:

- both symbols are exported;
- the major of `swimble_plugin_abi_version()` equals `SWIMBLE_EXT_ABI_MAJOR` (1);
- the user trusts the plugin's current hash;
- the user has not switched the plugin's extension off.

Inside `attach`:

1. Check `SWIMBLE_ABI_MAJOR_OF(host->abi)` and, with `SWIMBLE_HAS`, any host fields you need.
2. Keep the `host` pointer. It stays valid for the life of the process. **Never copy the struct**, and pass the original pointer as the first argument of every host and service call.
3. Fill `*out`. The host has zeroed it and set `out->struct_size` to the size it accepts. Write at most that many bytes, then set:
   - `out->struct_size = min(sizeof(SwimblePluginV1), host's value)`;
   - `out->abi = SWIMBLE_EXT_ABI_VERSION` (a mismatching major is treated as a failed attach);
   - `requested_caps`, `user_data`, `on_host_event` and `on_detach`.
4. You may look up services now, but do not call services that need a connection yet.
5. Return `SWIMBLE_OK`. Any other status makes Swimble treat the plugin as a plain Mumble plugin, and `on_detach` is then never called.

**Detecting Swimble:** a plugin runs inside Swimble with the extension exactly when `attach` was called before `mumble_init`. If it was not called, or failed, keep working as a plain Mumble plugin.

`SwimbleHostV1` fields:

- `struct_size` and `abi`.
- `host_version`, packed as `SWIMBLE_VERSION_PACK(major, minor, patch)`.
- `plugin_id`: the id `mumble_init` will receive.
- `granted_caps`: a snapshot taken at attach. Use `swimble.permissions` for the live value.

Functions on the host table:

| Function | Semantics |
|---|---|
| `get_service(host, name, min_version, &vtable, &version)` | Look a service up by name (`SWIMBLE_SERVICE_*`). Returns `SWIMBLE_NOT_FOUND` if it is missing or older than `min_version`. The vtable is static. Looking a service up needs no capability; the individual functions check capabilities. |
| `release(host, &buf)` | Free a host-allocated `SwimbleBuf` and zero it. NULL or zeroed buffers are a no-op. Works even after detach. |
| `log(host, level, message)` | `SWIMBLE_LOG_ERROR/WARN/INFO/DEBUG`. Writes to Swimble's plugin log (standard error of the Swimble process, prefixed `[plugin <key> <id>]`), never to chat. |

Plugin callbacks:

- `on_host_event(user_data, const SwimbleEvent *)` receives every event on plugin-main.
- `on_detach(user_data)` is called once on plugin-main, after `mumble_shutdown` and after the host has withdrawn everything you published. It is also called if `mumble_init` fails after a successful attach. From the moment `on_detach` is called, every host call except `release` returns `SWIMBLE_DETACHED` (void functions such as `log` become no-ops) and no more events or sink callbacks arrive. Do any cleanup that needs the host in `mumble_shutdown`; use `on_detach` only to free your own state.

### Versioning

- **Majors must match.** A major bump is a breaking change, and the host will not call `attach` for a mismatching major.
- **Minors only append fields.** Every table, event and sink struct starts with `uint32_t struct_size`. Before touching a field added after the minor you compiled against, probe it with **`SWIMBLE_HAS(tbl, field)`**. It is true when `struct_size` covers the field; a NULL `tbl` gives false. Function pointers that are present may still be NULL if the host does not implement them.
- `SwimbleStr` and `SwimbleBuf` are frozen by-value types without `struct_size`. They never change.
- **Each service is versioned on its own** (`SWIMBLE_SERVICE_*_VERSION`). All are version 1 in v1.0, except `swimble.ui`, which is now version 2 (additive: see [`swimble.ui`](#swimbleui-swimbleuiv1)). A service that is missing or too old only loses that feature. `get_service` reports the version actually offered in `*version`; ask for the lowest version you can work with and enable newer features only when the reported version is high enough.
- `SWIMBLE_CAP_*`, `SWIMBLE_EV_*` and status values are frozen for v1: new ones may be added, and existing ones never change meaning.
- `SWIMBLE_EXT_ABI_VERSION` packs the major into the high 16 bits and the minor into the low 16 bits. Read them with `SWIMBLE_ABI_MAJOR_OF` / `SWIMBLE_ABI_MINOR_OF`.

### Conventions

- **Status codes** (`swimble_status_t`):

  | Code | Value | Meaning |
  |---|---|---|
  | `SWIMBLE_OK` | 0 | Success. |
  | `SWIMBLE_UNSUPPORTED` | -1 | Not supported by this host. |
  | `SWIMBLE_DENIED` | -2 | Capability not granted, or the user declined. |
  | `SWIMBLE_INVALID_ARG` | -3 | An argument is NULL, malformed, out of range, or not valid JSON. |
  | `SWIMBLE_DETACHED` | -4 | The plugin has been detached. |
  | `SWIMBLE_BUSY` | -5 | A queue or buffer is full; nothing was consumed. Also returned when a connection is not synchronized yet. |
  | `SWIMBLE_NOT_FOUND` | -6 | The object does not exist. |
  | `SWIMBLE_TIMEOUT` | -7 | Too late. |
  | `SWIMBLE_RATE_LIMITED` | -8 | A rate limit was hit. |
  | `SWIMBLE_TOO_LARGE` | -9 | A payload exceeds a documented size limit. |
  | `SWIMBLE_INTERNAL` | -10 | An unexpected host error. |

- **`SwimbleStr` arguments** are borrowed for the call only. They are UTF-8, not necessarily NUL-terminated, and `ptr` may be NULL only when `len == 0`. `SWIMBLE_STR("literal")` builds one.
- **`SwimbleBuf` outputs** are allocated by the host.
  - On `SWIMBLE_OK` you own the buffer: release it exactly once with `host->release`.
  - On any other status the host zeroes it; never release it then.
  - Text results are NUL-terminated, and `len` excludes the NUL.
- **JSON parameters** are UTF-8 JSON. Unknown fields are ignored, and malformed JSON returns `SWIMBLE_INVALID_ARG`.
- **Pointers inside a `SwimbleEvent`** are valid only until `on_host_event` returns.
- **Host functions never block** on network or UI. Operations whose result is not known immediately return a request id and report completion with an event.

### Capabilities

Request capabilities in `SwimblePluginV1.requested_caps`, and list them in the manifest so the trust sheet shows them before the first enable (see [§4](#4-the-manifest-swimble-block)). The trust sheet pre-selects what you request, and the user can untick items. Ask for more at runtime with `permissions->request`.

| Bit | Name (manifest / `plugins.json`) | Unlocks |
|---|---|---|
| `SWIMBLE_CAP_UI` | `ui` | `swimble.ui`, and receiving `SWIMBLE_EV_UI` (except from the overlay slot) |
| `SWIMBLE_CAP_STORAGE` | `storage` | `swimble.storage` |
| `SWIMBLE_CAP_SECRETS` | `secrets` | `settings->get_secret` / `set_secret` |
| `SWIMBLE_CAP_NOTIFY` | `notify` | `swimble.notify` |
| `SWIMBLE_CAP_PROMPTS` | `prompts` | `swimble.prompts` |
| `SWIMBLE_CAP_NET_PLUGIN_DATA` | `net_plugin_data` | `net->send_plugin_data` |
| `SWIMBLE_CAP_CHAT_READ` | `chat_read` | Receiving `SWIMBLE_EV_TEXT_MESSAGE` (observation) |
| `SWIMBLE_CAP_CHAT_WRITE` | `chat_write` | `chat->send_message`, `chat->post_card` |
| `SWIMBLE_CAP_CHAT_FILTER` | `chat_filter` | Chat filters and slash commands |
| `SWIMBLE_CAP_SERVER_ACTIONS` | `server_actions` | `swimble.server_actions` |
| `SWIMBLE_CAP_SHORTCUTS` | `shortcuts` | `swimble.shortcuts` |
| `SWIMBLE_CAP_OVERLAY` | `overlay` | `swimble.overlay`, the `overlay` UI slot (through `swimble.ui` it also needs `ui`), and receiving `SWIMBLE_EV_UI` from the overlay |
| `SWIMBLE_CAP_VIDEO` | `video` | `swimble.video` |
| `SWIMBLE_CAP_CAPTURE_SCREEN` | `capture_screen` | Capture kinds `screen` and `window` |
| `SWIMBLE_CAP_CAPTURE_CAMERA` | `capture_camera` | Capture kind `camera` |
| `SWIMBLE_CAP_CAPTURE_AUDIO` | `capture_audio` | Capture kind `system_audio`, and `"audio":true` on any capture |
| `SWIMBLE_CAP_AUDIO_SOURCE` | `audio_source` | `swimble.audio` |
| `SWIMBLE_CAP_AUDIO_TRANSMIT` | `audio_transmit` | Transmitted audio sources |
| `SWIMBLE_CAP_MULTI_CONNECTION` | `multi_connection` | The AllConnections binding policy |
| `SWIMBLE_CAP_OPEN_URL` | `open_url` | `core->open_url` |

No capability is needed for `swimble.core` (except `open_url`), `swimble.connections`, `swimble.settings` (except secrets), `swimble.timers`, `permissions->query`, or the lifecycle and state events.

### Services

All 17 services exist in v1.0. Every function takes `const void *host` (your `host` pointer) as its first argument. Limits in the tables are the host's current values.

#### `swimble.core` (`SwimbleCoreV1`)

| Function | Semantics |
|---|---|
| `get_info(&json)` | `{"app_version","host_version","abi","bundle_dir","data_dir","plugin_key","plugin_id","platform"}`. `bundle_dir` is the directory the library was loaded from; for an installed bundle it is the bundle root, holding your extracted `<swimble>` components. `data_dir` is a per-plugin writable directory, created on first request. |
| `open_url(url)` | Needs `open_url`. Only `http`, `https` and `mailto` are allowed (others: `INVALID_ARG`). |

#### `swimble.connections` (`SwimbleConnectionsV1`)

Visibility follows your binding: under BoundConnection only the bound id is listed or accessible, and other ids are `NOT_FOUND`.

| Function | Semantics |
|---|---|
| `get_bound(&conn)` | Your active connection: the bound one, or under AllConnections the focused or first live one. `NOT_FOUND` if unbound. |
| `get_focused(&conn)` | The focused window's connection, even if you cannot see it, so you can offer `request_bind`. |
| `list(&json)` | `[{"id","title","host","port","synchronized","focused","bound","local_session"}]` |
| `title(conn, &text)` | The window title. |
| `request_bind(conn)` | Asks the user "Use ‹plugin› in this window?".<br>• Accepted: `SWIMBLE_EV_BINDING_CHANGED`.<br>• Declined: no event.<br>• Asking for the connection you already use: `OK` without a prompt. |
| `get_user(conn, session, &json)` | `{"session","name","user_id","channel","hash","comment"?,"mute","deaf","self_mute","self_deaf","suppressed","priority","recording","talking","talking_state","listening","has_texture"}`. `talking_state` is the `MUMBLE_TS_*` value. A long comment is fetched on demand: until it arrives, `comment` is missing and `comment_pending` is `true`. The call requests it, so call again once it changes. |
| `get_channel(conn, channel, &json)` | `{"id","parent","name","description"?,"position","temporary","max_users","links"}`. A long description is fetched on demand the same way (`description_pending`). |

#### `swimble.net` (`SwimbleNetV1`)

| Function | Semantics |
|---|---|
| `send_plugin_data(conn, receivers, count, data, len, data_id)` | Needs `net_plugin_data`. Same rules as Mumble's `sendData`:<br>• payload ≤ 1000 B (`TOO_LARGE`);<br>• data id ≤ 100 B, UTF-8 without NUL (`INVALID_ARG`);<br>• every receiver must exist (`NOT_FOUND`, nothing sent);<br>• server older than 1.4: `UNSUPPORTED`;<br>• connection not synchronized: `BUSY`.<br>Returns `RATE_LIMITED`, without sending, when the local token bucket (4 msg/s, burst 15, shared with every plugin and with Mumble-API `sendData`) is empty. Receivers get it through `mumble_onReceiveData`, in Mumble too. |
| `rate_budget(conn, &tokens_per_s, &available)` | The current estimate. Either out pointer may be NULL. |

Text messages are sent and observed through `swimble.chat`. `SwimbleNetV1` has no text functions.

#### `swimble.ui` (`SwimbleUiV1`)

Needs `ui`. The `overlay` slot additionally needs `overlay`.

| Function | Semantics |
|---|---|
| `set_tree(slot, json)` | Replace the slot's tree with a `{"v":"sui/1","root":{...}}` document. |
| `patch_tree(slot, patch)` | Apply `{"v":"sui/1","ops":[...]}`. All or nothing. `NOT_FOUND` if the slot has no tree. |
| `clear_tree(slot)` | Remove the tree. A missing slot is `OK`, and so is a connection that is already gone, so you can clean up. |
| `open_window(id, options)` | Open or raise the window whose tree lives in `window:<id>`. The tree must exist (`NOT_FOUND`). Options: `{"title","width","height","resizable","floating","presentation"}`; unknown keys are ignored, a known key with a wrong type or value is `INVALID_ARG`. |
| `close_window(id)` | Close it, in whichever presentation it is shown. The tree is kept. |

**Version 2** keeps the `SwimbleUiV1` vtable unchanged and adds, still within `sui/1` (older hosts ignore the new fields, so check the version `get_service` reports before relying on them):

- **`"presentation"` for `open_window`:** `"window"` (default) opens a separate window, as in version 1. `"stage"` opens a *dockable* presentation the user controls:
  - **Docked** (default): in the stage area above the chat of the server window your plugin is bound to (else the focused server window), with a slim header (title, Picture in Picture, Pop Out, Close) and a height the user can drag.
  - **Picture in Picture:** a small floating panel inside that server window that snaps to a corner, with Expand, Pop Out and Close on hover.
  - **Window:** a separate window with a "Dock in Main Window" toolbar button.

  Swimble remembers the user's last mode per window id and reuses it the next time you open that window. Only one presentation is shown at a time. When the user closes a plugin window in any mode (or a plain window), a version 2 host sends a UI event with slot `window:<id>`, node `window`, action `close`; switching modes sends nothing.
- **Native video player:** a `video` node with `"controls": true` gets player chrome drawn by Swimble (title, LIVE pill, volume, up to four icon `actions` in the control bar, a settings menu, a debug-info overlay, fullscreen). See [`sui-1.md`](rust-core/include/sui-1.md#native-player-controls-swimbleui-v2).
- **Badges:** `"style": "filled"` (a solid capsule; `"color": "red"` makes a live pill), and badges or images with an `"id"` in `user_decoration` / `channel_decoration` are clickable (`click` events with the decoration's context).

- **Limits:**
  - 256 KiB of JSON, depth 32, 4096 nodes, 64 KiB per string, 256 ops per patch; beyond any of these: `TOO_LARGE`;
  - 128 trees per plugin (`BUSY`).
- **Per-connection slots** (`hud:`, `inspector:`, `stage:`, `toolbar:`) must name a connection visible to you (`NOT_FOUND`).
- **Interaction** arrives as `SWIMBLE_EV_UI`.
- See [UI slots](#ui-slots) and [`sui/1`](#sui1-in-one-page).

#### `swimble.settings` (`SwimbleSettingsV1`)

| Function | Semantics |
|---|---|
| `register_schema(json)` | `{"v":1,"fields":[{"key","type":"bool\|int\|double\|string\|choice\|secret","label","help","default","min","max","options":[...]}]}`. Swimble renders it natively on your page in Settings ▸ Plugins. Register it on every enable; it is not persisted. Replaces any earlier schema. Limits: 64 KiB schema, 256 fields, keys ≤ 128 B. |
| `get(key, &json)` | The stored value, or the schema default (`null` if there is none). `NOT_FOUND` for keys outside the schema and for `secret` fields. Before `register_schema`, `get` returns `NOT_FOUND` for keys that were never set. |
| `set(key, json)` | Before `register_schema`, any key is stored without validation (size limits still apply). Once a schema is registered, values are validated against it:<br>• unknown key: `NOT_FOUND`;<br>• wrong type, out of range, not an option, or a `secret` field: `INVALID_ARG`;<br>• value over 64 KiB, or the file over 1 MiB: `TOO_LARGE`.<br>Your own `set`s do **not** produce `SETTINGS_CHANGED`. |
| `get_secret(key, &value)` / `set_secret(key, value)` | Need `secrets`. Stored in the Keychain as generic passwords with service `com.swimble.plugin.<plugin_key>` and account `<key>`. **Not isolated between plugins:** any code in the process can read them directly. Values ≤ 64 KiB; an empty value deletes. |

Values persist in `<data_dir>/settings.json`. User edits arrive as `SWIMBLE_EV_SETTINGS_CHANGED` `{"keys":[...]}`.

#### `swimble.prompts` (`SwimblePromptsV1`)

Needs `prompts`. Swimble shows these as native sheets titled "‹Plugin› asks". At most one is visible per plugin and at most 5 per minute (`RATE_LIMITED`).

| Function | Semantics |
|---|---|
| `show(json, &request)` | `{"title","message"?,"buttons":[{"id","label","role":"default\|cancel\|destructive"}],"fields"?:[{"id","type":"text\|secure\|toggle","label","value"}],"conn"?}`: 1–4 buttons and up to 8 fields. The answer arrives as `SWIMBLE_EV_PROMPT_RESULT`. |
| `cancel(request)` | Dismiss the prompt; a result with `{"cancelled":true}` follows. |

#### `swimble.notify` (`SwimbleNotifyV1`)

Needs `notify`. At most 10 posts per minute (`RATE_LIMITED`); withdrawals are not limited.

| Function | Semantics |
|---|---|
| `post(json)` | `{"id"?,"title","body"?,"sound"?,"conn"?}`: title ≤ 256 B, body ≤ 4 KiB. Re-posting the same `id` replaces the notification. |
| `withdraw(id)` | Remove a notification posted with that `id`. |

#### `swimble.storage` (`SwimbleStorageV1`)

Needs `storage`. A per-plugin persistent key-value store.

| Function | Semantics |
|---|---|
| `kv_get(key, &value)` | The bytes stored under `key`, or `NOT_FOUND`. |
| `kv_set(key, value, len)` | Key 1–256 B UTF-8, value ≤ 1 MiB. Written atomically and **durable on return**. Quotas: 4096 keys (`BUSY`) and 64 MiB in total (`TOO_LARGE`). |
| `kv_delete(key)` | Deleting a missing key is `OK`. |
| `kv_list(prefix, &json)` | A sorted JSON array of keys; an empty prefix lists all. |

Storage calls do local file I/O on the calling thread.

#### `swimble.permissions` (`SwimblePermissionsV1`)

| Function | Semantics |
|---|---|
| `query(&granted)` | The currently granted bits. No capability needed. |
| `request(caps, reason, &request)` | Shows a sheet with `reason` (≤ 1024 B). `caps` must be non-zero v1 bits. At most 4 requests may be pending (`BUSY`). If everything is already granted, it is answered immediately. The answer arrives as `SWIMBLE_EV_PERMISSION`. |

#### `swimble.chat` (`SwimbleChatV1`)

| Function | Cap | Semantics |
|---|---|---|
| `send_message(conn, target, html)` | `chat_write` | `target` is one of:<br>• `{"channel":id,"tree":bool}`<br>• `{"users":[session,...]}`<br>• `{"current":true}` (the local user's channel)<br>Rules:<br>• the connection must be synchronized (`BUSY`);<br>• named channels and users must exist (`NOT_FOUND`);<br>• empty `html` is `INVALID_ARG`;<br>• `html` over 256 KiB, or over the server's `message_length` / `image_message_length`, is `TOO_LARGE`.<br>Plugin-sent messages skip the outgoing filters. |
| `register_command(spec)` | `chat_filter` | `{"name","summary"?,"usage"?,"completions"?}`. Names are `[a-z0-9_-]{1,32}` (a leading `/` is stripped), at most 32 per plugin. A name owned by another plugin is `BUSY`; re-registering your own replaces it. Typed `/name args` arrives as `SWIMBLE_EV_CHAT_COMMAND` and is never sent to the server. |
| `unregister_command(name)` | `chat_filter` | |
| `set_incoming_filter(on)` / `set_outgoing_filter(on)` | `chat_filter` | Opt in to filtering. Filter requests arrive as `SWIMBLE_EV_TEXT_MESSAGE` with `SWIMBLE_TEXTF_FILTER`. |
| `resolve_filter(request, verdict, html)` | `chat_filter` | Verdict `SWIMBLE_FILTER_PASS`, `_REPLACE` (with `html`) or `_DROP`. Each plugin gets **50 ms**; if it does not answer, PASS is applied. Late answers return `TIMEOUT`. |
| `post_card(conn, json)` | `chat_write` | `{"title"?,"tree":{sui/1 document},"reply_to"?}`: a local-only card in that window's chat. Not sent to the server. **Not shown yet:** the call is validated and accepted, but this version of Swimble does not display cards, and controls inside a card send no `SWIMBLE_EV_UI` (there is no card UI slot). |

Filters run as a chain, in the order plugins enabled them; each plugin sees the html as rewritten by earlier plugins. The first DROP wins.

#### `swimble.server_actions` (`SwimbleServerActionsV1`)

Needs `server_actions`. Murmur checks permissions as always. Actions are attributed to your plugin in the chat.

| Function | Semantics |
|---|---|
| `perform(conn, json_action, &request)` | One of: `move`, `mute`, `deafen`, `kick`, `ban`, `priority_speaker`, `join` (with optional `password`), `listen`/`unlisten`, `set_comment`, `set_avatar` (`png_base64`; empty clears), `set_whisper_target` (`target_id` 1–30), `query_users`. The exact JSON is in the header.<br>• Connection not synchronized: `BUSY`.<br>• Named sessions or channels must exist: `NOT_FOUND`.<br>• Size limits: reason 1 KiB, comment 128 KiB, avatar 1 MiB.<br>The outcome arrives as `SWIMBLE_EV_SERVER_ACTION_RESULT` (Murmur's PermissionDenied → `SWIMBLE_DENIED`; `query_users` replies carry `{"users":[...]}`). |

#### `swimble.shortcuts` (`SwimbleShortcutsV1`)

Needs `shortcuts`. Plugins never see raw keys and never install key taps. Users bind your actions in Settings ▸ Plugins.

| Function | Semantics |
|---|---|
| `declare(json)` | `[{"id","label","hold"?}]`: up to 64 actions, ids `[A-Za-z0-9_.-]{1,64}`. Replaces the earlier list. Presses arrive as `SWIMBLE_EV_SHORTCUT`; releases are delivered only for `hold` actions. |
| `get_bindings(&json)` | `{"action_id":"⌥F5"\|null}` for every declared action. |

#### `swimble.timers` (`SwimbleTimersV1`)

No capability needed. Timers let simple plugins work without threads of their own.

| Function | Semantics |
|---|---|
| `start(interval_ms, repeat, &timer)` | Minimum interval 10 ms; at most 64 live timers (`BUSY`). Fires as `SWIMBLE_EV_TIMER` on plugin-main. A repeating timer that falls behind is coalesced: the fire count still advances. |
| `cancel(timer)` | No TIMER event for that timer is delivered after this returns on plugin-main. An unknown or finished timer is `NOT_FOUND`. |

#### `swimble.overlay` (`SwimbleOverlayV1`)

Needs `overlay`. Contributions to the floating speaker overlay.

| Function | Semantics |
|---|---|
| `set_contribution(json)` | `{"v":"sui/1","root":{...},"placement":"top\|bottom\|per_user","conn"?}` (placement defaults to `top`). Stored as your `overlay` slot. |
| `clear_contribution()` | Clearing nothing is `OK`. |

#### `swimble.video` (`SwimbleVideoV1`)

Needs `video`. Surfaces are rendered by Swimble (`AVSampleBufferDisplayLayer`) and placed in `sui` trees as `{"type":"video","surface_id":N}`.

| Function | Semantics |
|---|---|
| `create_surface(conn, json, &surface)` | `{"label","user"?,"kind":"camera\|screen\|other","aspect"?}`. `conn` is -1 or a visible connection. Ids start at 1 and are never reused. |
| `push_pixel_buffer(surface, cvpixelbuffer, pts_us, flags)` | NV12 or BGRA, preferably IOSurface-backed. The host retains what it needs. macOS only; elsewhere `UNSUPPORTED`. |
| `push_i420(surface, y,u,v, strides, w, h, rotation, pts_us)` | Planes are copied before the call returns. `rotation` is 0, 90, 180 or 270. Maximum dimension 8192. |
| `update_surface(surface, json)` | Change the metadata. |
| `end_surface(surface)` | End the surface. Its id is never reused. |

Pushing is **wait-free**: the latest frame wins and undisplayed older frames are dropped. Flags: `SWIMBLE_FRAME_KEY`, `SWIMBLE_FRAME_MIRRORED`. Size and visibility arrive as `SWIMBLE_EV_SURFACE_VISIBILITY`; pause decoding for hidden surfaces.

#### `swimble.capture` (`SwimbleCaptureV1`)

Host-driven capture: the ScreenCaptureKit picker, AVCaptureSession cameras, and a system-audio tap that excludes Swimble. Needs the capability for the kind requested. While a stream, or a declared activity, is live, Swimble shows a "‹Plugin›: sharing [Stop]" chip.

| Function | Semantics |
|---|---|
| `start(json, sink, &stream)` | `{"kind":"screen\|window\|camera\|system_audio","picker":true,"device"?,"width"?,"height"?,"fps"?,"audio"?}`. Returns at once, with stream ids that are never 0 and never reused. `CAPTURE_STARTED`, or `CAPTURE_ENDED` with status `DENIED` on refusal, follows. At most 8 live streams. |
| `stop(stream)` | `sink->on_ended` follows asynchronously. |
| `list_devices(&json)` | `[{"id","kind":"camera\|microphone","name"}]`. Needs any capture capability. |
| `declare_capture_active(json, active)` | For plugins that capture on their own: `{"id","kind":"screen\|camera\|audio","label"}` shows or hides the chip. [Stop] sends `CAPTURE_ENDED` with id 0 and `{"reason","id"}`. |

`SwimbleCaptureSinkV1` (`on_video_frame`, `on_audio`, `on_ended`):

- The host copies the struct. `user_data` must stay valid until `on_ended`.
- Callbacks run on **host capture threads**, not plugin-main. They must be fast and must not call `stop` for their own stream synchronously.
- Buffers are borrowed; `CFRetain` a pixel buffer to keep it.
- `on_ended` is always the final callback. It runs exactly once and never overlaps another callback.
- On detach, every stream is ended with `SWIMBLE_DETACHED`, and the host waits until each `on_ended` has returned.

#### `swimble.audio` (`SwimbleAudioV1`)

Needs `audio_source`. Transmitted sources also need `audio_transmit`.

| Function | Semantics |
|---|---|
| `create_source(conn, json, &source)` | `{"label"?,"transmit"?,"local"?,"gain"?}`:<br>• `gain` is 0–4;<br>• `local` defaults to `!transmit`;<br>• a source that is neither is `INVALID_ARG`.<br>A transmitted source is sent on `conn` (-1 = your active connection). At most 16 sources. |
| `push(source, pcm, frames, channels, rate)` | Interleaved float PCM, any rate. It is resampled to 48 kHz; mono is copied to both channels, and only the first two of more channels are used. Each destination queues about **500 ms**. If not all frames fit, returns `BUSY` without consuming anything; a block that could never fit is `TOO_LARGE`. |
| `destroy_source(source)` | Queued audio is discarded. |

Transmitted audio **follows the transmission gate** (PTT, VAD, mute) like the microphone. Audio that the gate cuts is dropped rather than sent late. The host also keeps a per-source volume and mute; a muted source, or one whose grant was revoked, keeps draining silently.

### Events

`SwimbleEvent` fields:

- `kind`, `connection` (-1 when the event is not tied to a connection), `id` and `value`;
- `json`: never NULL, `"{}"` when empty;
- optional `data`/`data_len`.

Events are delivered on plugin-main. Except for `FOCUSED_CONNECTION`, events tied to a connection your binding does not admit are filtered out.

| Kind | conn | id | value | json |
|---|---|---|---|---|
| `SWIMBLE_EV_UI` (1) | `context.conn`, else the slot's connection, else -1 | 0 | 0 | `{"slot","node","action","value","context"}` |
| `SWIMBLE_EV_PROMPT_RESULT` (2) | -1 | request | button index (-1 cancelled) | `{"button","fields":{...}}` or `{"cancelled":true}` |
| `SWIMBLE_EV_SURFACE_VISIBILITY` (3) | surface conn | surface | 1 visible | `{"visible","width","height","scale"}` |
| `SWIMBLE_EV_FOCUSED_CONNECTION` (4) | new or -1 | 0 | old or -1 | `{}` |
| `SWIMBLE_EV_BINDING_CHANGED` (5) | new bound or -1 | 0 | old or -1 | `{"policy":"bound"\|"all"}` |
| `SWIMBLE_EV_CAPTURE_STARTED` (6) | -1 | stream | 0 | `{"kind","label","width","height","rate"}` |
| `SWIMBLE_EV_CAPTURE_ENDED` (7) | -1 | stream (0 = declared) | status | `{"reason"}` (plus `"id"` for declared activities) |
| `SWIMBLE_EV_PERMISSION` (8) | -1 | request | requested bits now granted | `{"granted":[names],"denied":[names]}` |
| `SWIMBLE_EV_SETTINGS_CHANGED` (9) | -1 | 0 | 0 | `{"keys":[...]}` (user edits only) |
| `SWIMBLE_EV_TEXT_MESSAGE` (10) | conn | filter request or 0 | `SWIMBLE_TEXTF_*` | `{"actor","channels","users","trees","html"}`. Observation needs `chat_read`; with `SWIMBLE_TEXTF_FILTER` set, answer with `resolve_filter`. |
| `SWIMBLE_EV_CHAT_COMMAND` (11) | conn | 0 | 0 | `{"name","args","channel"}` |
| `SWIMBLE_EV_SHORTCUT` (12) | -1 | 0 | 1 press, 0 release | `{"action"}` |
| `SWIMBLE_EV_TIMER` (13) | -1 | timer | fire count (from 1) | `{}` |
| `SWIMBLE_EV_USER_STATE` (14) | conn | session | 0 | `{"changed":[...],"user":{get_user object}\|null}` |
| `SWIMBLE_EV_CHANNEL_STATE` (15) | conn | channel | 0 | `{"changed":[...],"channel":{get_channel object}\|null}` |
| `SWIMBLE_EV_TRANSMISSION` (16) | conn | 0 | 1 talking | `{"mode":"continuous\|voice_activation\|push_to_talk","talking"}` |
| `SWIMBLE_EV_APP_STATE` (17) | -1 | 0 | 1 foreground | `{"foreground"}` |
| `SWIMBLE_EV_CONNECTION_STATE` (18) | conn | 0 | `SWIMBLE_CONN_CONNECTED/SYNCHRONIZED/DISCONNECTED` | `{"state"}` |
| `SWIMBLE_EV_SERVER_ACTION_RESULT` (19) | conn | request | status | `{"error"?}` (plus `"users"` for `query_users`) |

Notes:

- **`changed` field names.**
  - Users: `name`, `channel`, `mute`, `deaf`, `self_mute`, `self_deaf`, `suppressed`, `priority`, `recording`, `comment`, `texture`, `listening`.
  - Channels: `name`, `parent`, `description`, `position`, `links`, `permissions`, `max_users`.
- **`CONNECTION_STATE`** is the extension counterpart of the lifecycle callbacks, after binding (including synthetic rebinds). You get it *and* the Mumble callback. The remaining Mumble events (user/channel added, removed, entered, exited, renamed; talking state; plugin data; keys) arrive only as Mumble callbacks.
- **Ignore unknown kinds.** New kinds may be added in later minors.

### `sui/1` in one page

UI is declarative JSON that Swimble renders with native SwiftUI (Liquid Glass) controls. Plugins never ship views. The full schema is in [`sui-1.md`](rust-core/include/sui-1.md); in short:

- **Document:** `{"v":"sui/1","root":{...}}`. Every node has a `"type"`. `"id"` is required on interactive nodes and unique within the document.
- **Layout:** `vstack`, `hstack` (`spacing?`), `zstack`, `scroll`, `form`, `list`, `section` (`title?`, `footer?`), `menu` (`label`, `symbol?`), `spacer`, `divider`.
- **Content:**
  - `label` (`text`, `style?`, `symbol?`, `color?`)
  - `markdown`
  - `image` (an SF Symbol)
  - `badge` (`style?`: `tinted` or `filled`, v2)
  - `progress`
  - `link` (`http`, `https` or `mailto` only)
  - `video` (`surface_id`; with `"controls": true` a native player, v2)
- **Controls** report `action`/`value` in `SWIMBLE_EV_UI`:

  | Control | `action` |
  |---|---|
  | `button` | `click` |
  | `toggle`, `picker`, `slider` (sent on release), `stepper` | `change` |
  | `text_field`, `secure_field` | `submit` |

  Controls are **not two-way bound**: Swimble shows the user's change immediately, and the plugin confirms or reverts it by updating its tree.
- **Patches** (`update`, `replace`, `insert`, `remove`) address nodes by `id`, apply in order, and are all-or-nothing.
- **Forward compatibility:** unknown node types render as nothing, and unknown fields are ignored.

### UI slots

| Slot | Where it appears |
|---|---|
| `settings` | Your page in Settings ▸ Plugins, below the settings-schema form. |
| `window:<id>` | A plugin window (`id` is `[A-Za-z0-9_.-]{1,64}`). Open it with `open_window`. |
| `hud:<conn>` | The floating voice HUD of a server window. |
| `inspector:<conn>` | The side panel of a server window. |
| `stage:<conn>` | The area above the chat (video tiles go here). |
| `toolbar:<conn>` | The server window's toolbar (buttons and menus only). |
| `user_menu` / `channel_menu` | User and channel context menus. Events carry `context.conn` plus `context.session` or `context.channel`. |
| `app_menu` | The Plugins menu. |
| `menubar` | The MenuBarExtra. |
| `channel_decoration` / `user_decoration` | Badges and icons in the channel tree. Root children carry `"for"` (channel id or session) and `"conn"`. With `swimble.ui` v2, a `badge` or `image` that has an `"id"` is clickable and sends `click` with `context.conn` plus `context.session` or `context.channel`. |
| `status` | Window status chips. |
| `overlay` | The floating speaker overlay; usually set through `swimble.overlay`. |

Menu-like slots render only `button`, `toggle`, `menu`, `divider` and `label`. Per-connection slots are tied to a window. When you are rebound (`BINDING_CHANGED`), clear the old connection's slots and publish to the new one.

### Threading rules

1. **Callbacks:** `on_host_event`, `on_detach` and every Mumble callback run on the single `swimble-plugin-main` thread. That makes them serialized, so no locking is needed between callbacks. Do not block in them.
2. **Host and service functions** may be called from **any** thread, including re-entrantly from inside `on_host_event`. They never block on network or UI. (`swimble.storage` does blocking local file I/O on the caller's thread.)
3. **Capture sinks** run on host capture threads. **Audio hooks** (Mumble API) run on the audio thread, within their time budget.
4. **Mumble API functions** called from your own threads queue to plugin-main and may time out after 800 ms (see deviation 2). Calls from plugin-main run inline.
5. **Never wait** on plugin-main from a sink, an audio hook or your own thread while plugin-main might be waiting for you.
6. **Teardown:** in `mumble_shutdown`, stop your threads and make sure none will call the host again. You can still call services during shutdown; everything is withdrawn after it returns, before `on_detach`.

---

## 4. The manifest `<swimble>` block

A `.mumble_plugin` is a zip holding `manifest.xml` plus files. Mumble reads `<bundle>`, `<assets>`, `<name>` and `<version>`, and ignores unknown root elements. Swimble additionally reads an optional root **`<swimble abi="1">`** block:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<bundle version="1.0.0">
  <assets>
    <plugin os="macos" arch="universal">libmyplugin.dylib</plugin>
    <plugin os="macos" arch="x64">libmyplugin.dylib</plugin>
    <plugin os="macos" arch="x86_64">libmyplugin.dylib</plugin>
    <plugin os="macos" arch="arm64">libmyplugin.dylib</plugin>
    <plugin os="linux" arch="x64">libmyplugin.so</plugin>
  </assets>
  <name>My Plugin</name>
  <version>1.2.0</version>
  <swimble abi="1">
    <component id="engine" os="macos" arch="universal"
               sha256="…64 hex digits…">swimble/libmy_engine.dylib</component>
    <component id="model" sha256="…" href="https://example.org/model.bin">swimble/model.bin</component>
    <permission>ui</permission>
    <permission>video</permission>
    <service min="1">swimble.ui</service>
    <service min="1">swimble.video</service>
    <update url="https://example.org/appcast.xml"/>
  </swimble>
</bundle>
```

| Element | Meaning |
|---|---|
| `<swimble abi="1">` | A block with an unknown `abi` is ignored. |
| `<component id os? arch? sha256 href?>path</component>` | An extra file for Swimble only. Every component present in the zip is SHA-256 verified; a mismatch installs nothing. A component for this platform (`os` = this OS or `any`, `arch` = native, `universal` or `any`) that is missing from the zip is an error, unless it has an `href`. Swimble does **not** download `href` components: your plugin fetches them itself. Find the files under `bundle_dir` (`core->get_info`). |
| `<permission>name</permission>` | Capability names from the [table](#capabilities). Shown on the trust sheet **before the first enable**, and pre-selected there. After each attach, the list is refreshed from `requested_caps`. |
| `<service min="N">name</service>` | Services you need. Currently recorded only (informational); not enforced at install. |
| `<update url>` | Recorded only; Swimble does not poll it. Updates come from `mumble_getUpdateDownloadURL` (see deviation 5). |

Paths are relative and must not escape the bundle. Mumble's installer extracts **only** the library named in `<assets>`, so `<swimble>` components and other files never reach stock Mumble. Swimble extracts every file.

---

## 5. Rust SDK

`rust-core/sdk/` is a separate Cargo workspace with its own `Cargo.lock`. It does not depend on Swimble's `mumble_core`.

| Crate | What |
|---|---|
| `swimble-plugin-sys` | Raw `#[repr(C)]` bindings for `MumblePlugin.h` (API 1.0/1.2) and `swimble_plugin.h`. `tests/layout.rs` checks every size, offset, constant and (with `clang`) signature against the C headers. |
| `swimble-plugin` | The safe wrapper, described below. |

What `swimble-plugin` provides:

- **The plugin trait.** `trait SwimblePlugin` plus `Context`. `Context::host()` returns `Some(Host)` only while attached; `None` means plain Mumble mode.
- **Typed events** (`Event`).
- **A `sui/1` builder:** `sui::` with `Slot`, `sui::doc`, the node constructors and `Patch`.
- **One handle per service:** `host.ui()`, `chat()`, `settings()`, `storage()`, `timers()`, `net()`, `notify()`, `prompts()`, `shortcuts()`, `audio()`, `video()`, `overlay()`, `connections()`, `permissions()`, `server_actions()`, `capture()`, `core()`. Each returns `None` if the service is missing.
- **`Mumble`**, a wrapper for all 38 Mumble API functions that frees host memory itself.
- **`export_swimble_plugin!`.**

```rust
use swimble_plugin::prelude::*;

struct Hello;

impl SwimblePlugin for Hello {
    fn name() -> &'static str { "Hello" }
    fn requested_caps() -> Caps { Caps::UI }
    fn on_init(ctx: &Context) -> Result<Self, MumbleError> {
        if let Some(ui) = ctx.host().and_then(|h| h.ui()) {
            ui.set_tree(Slot::Settings, &sui::doc(sui::form().child(sui::label("Hi")))).ok();
        }
        Ok(Hello) // without Swimble, ctx.host() is None: a plain Mumble plugin
    }
    fn on_event(&mut self, ctx: &Context, event: &Event) {
        if let Event::Ui(e) = event { ctx.log(&format!("{e:?}")); }
    }
}

export_swimble_plugin!(Hello);
```

### What the SDK does for you

- **`export_swimble_plugin!` emits:**
  - the six mandatory Mumble exports;
  - `setMumbleInfo`, `getVersion`/`getAuthor`/`getDescription`, `getFeatures`, `deactivateFeatures` and `getPluginFunctionsVersion`;
  - the connection, user, channel, talking, data and key callbacks;
  - both `swimble_plugin_*` exports.

  Every export is wrapped in `catch_unwind`. **Keep `panic = "unwind"`** (the default) so a panic never unwinds into the host. It always requests API 1.2.0.
- **Metadata is static.** `name`, `version`, `author`, `description`, `features` and `requested_caps` are associated functions, because hosts read them before `mumble_init` (validation loads).
- **Instance lifetime.** `on_init` creates the instance and it is dropped after `on_shutdown`. A re-enable gets a fresh instance.
- **Threading.** Callbacks run one at a time behind a mutex. If the host calls back into the plugin re-entrantly on the same thread, events are queued until the current callback returns, and Mumble callbacks return their default value.
- **Chat filters** go to `on_chat_filter`. The SDK sends the returned `FilterVerdict` for you; answer within 50 ms.
- **Errors** map to `Error::{Unsupported, Denied, InvalidArg, Detached, Busy, NotFound, Timeout, RateLimited, …}`.

### Not wrapped (yet)

- Positional-audio and audio-hook exports are not emitted, so a plugin needing them uses `swimble-plugin-sys` directly.
- The update-check exports are not emitted.
- Capture is exposed only as `unsafe Capture::start_raw` with a raw sink, and `Video::push_pixel_buffer` is `unsafe` too.

### Build

```sh
cargo test --manifest-path rust-core/sdk/Cargo.toml --locked --workspace
```

For your own crate:

- Set `crate-type = ["cdylib"]` and depend on `swimble-plugin`.
- On macOS, build each arch (`--target aarch64-apple-darwin` and `x86_64-apple-darwin`) and join them with `lipo -create`.
- Zip the library with a `manifest.xml` like the one in [§4](#4-the-manifest-swimble-block). For macOS, list:
  - two entries for x86_64, `arch="x64"` and `arch="x86_64"`, naming the same library. Stock Mumble matches its build's target arch by exact string, and that string is `x64` when the compiler detects the arch but `x86_64` when the build sets `CMAKE_OSX_ARCHITECTURES` (common on macOS). Swimble treats both as synonyms;
  - an extra `arch="universal"` entry for universal builds.

---

## 6. Recipe: one universal `.mumble_plugin`

The goal is one file that users can install in stock Mumble *or* Swimble, and that is richer in Swimble.

1. **Write an ordinary Mumble plugin first.** Implement the six mandatory exports and request API 1.2 (Mumble 1.5+), or 1.0 for older Mumble. Everything that must work everywhere goes through the Mumble API:
   - callbacks;
   - `sendData`/`onReceiveData`: the same wire format in both hosts, so Swimble and Mumble users interoperate;
   - `log` for chat lines.
2. **Add the two Swimble exports.** Keep `swimble_plugin_abi_version` pure. In `swimble_plugin_attach`, store `host`, fill `out` as described in [the handshake](#handshake), and look up the services you want. Do not start work there.
3. **Branch in `mumble_init`** on whether attach happened. With the Rust SDK this is `ctx.host()`.

   ```c
   static const SwimbleHostV1 *H;            // set in swimble_plugin_attach
   mumble_error_t mumble_init(mumble_plugin_id_t id) {
       plugin_id = id;
       if (!H) {                              // stock Mumble, or extension switched off
           start_plain_mode();                // e.g. config file, Mumble log lines, IPC to a helper app
           return MUMBLE_STATUS_OK;
       }
       start_swimble_mode();                  // settings schema, UI slots, shortcuts, in-process engine
       return MUMBLE_STATUS_OK;
   }
   ```

4. **Use the Swimble equivalent instead of the workaround** when attached:

   | Need | Plain Mumble | Swimble |
   |---|---|---|
   | Settings | A config file or chat commands | `swimble.settings` schema plus the `settings` slot |
   | Hotkeys | `onKeyEvent` (opt-in in Swimble) | `swimble.shortcuts` |
   | Feedback | `log` (chat) | `notify`, HUD and status slots (`chat->post_card` is accepted but not displayed yet) |
   | Background work | Your own threads | `swimble.timers` |
   | UI or heavy engine | A companion app over IPC | `sui/1` windows and slots, `swimble.video`, and an engine library shipped as a `<swimble><component>` |

5. **Ship Swimble-only payloads as `<swimble>` components** (for example `swimble/libmy_engine.dylib`), with their SHA-256 in the manifest. Mumble's installer never extracts them. In Swimble, locate them through `core->get_info` → `bundle_dir`, and `dlopen` them yourself. Keep the Mumble-facing library small. Remember that libraries are never unloaded.
6. **List your capabilities** as `<permission>` entries, so the trust sheet can ask before the first enable. Handle `SWIMBLE_DENIED` gracefully: the user may untick any capability. Ask again with `permissions->request` when the user uses that feature.
7. **Build universal macOS binaries** (arm64 + x86_64). Stock Mumble for macOS up to 1.5 is x86_64-only, and native Swimble on Apple Silicon is arm64.
8. **Follow the binding.**
   - React to `SWIMBLE_EV_BINDING_CHANGED`: move per-window UI and reset per-connection state.
   - Never assume connection ids are small or reused.
   - Only request `multi_connection` if you genuinely serve several windows at once.
9. **Clean up in `mumble_shutdown`.** Stop threads, cancel timers you track, and end surfaces and streams. The plugin may be re-enabled in the same process without being reloaded.
10. **Test both ways.**
    - In Swimble, switch the extension off in Settings ▸ Plugins: the plugin must behave exactly as in Mumble.

