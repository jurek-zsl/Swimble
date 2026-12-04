# Swimble for iPhone and iPad — Design

Date: 2026-12-04
Status: Draft for approval (reviewer questions answered)

## Intent

Ship a separate Swimble app for iPhone and iPad that runs on the same Rust core as the Mac app. It should not be a stretched Mac window. Its layout, touch interactions and settings are designed for phones and tablets. Its job is **talking on the go**: connect to a Murmur server, move between channels and talk, even with the screen locked or while using another app.

Distribution for now is **signed IPA (ad-hoc/development) and TestFlight only**. App Store submission comes later. We don't design around App Store review yet, but we avoid choices that would block it: real background-audio use, a proper microphone usage string, and no loading of outside code.

## Goals

- An iOS/iPadOS 26 app built from the same Xcode project as a second target (`SwimbleMobile`).
- The connection and state logic (`MumbleStore`, models, URL parsing, keychain, uniffi bindings) is shared with the Mac app, not copied, so a protocol or state fix lands in both.
- "Talk on the go" scope (below), with iPhone and iPad layouts designed for each.
- Voice keeps working when the app is in the background or the screen is locked, and recovers from phone calls, Siri and route changes (AirPods, CarPlay, wired, speaker).
- A script-driven build: Rust core and Opus for iOS device and simulator, then `xcodebuild` and archive or export to a signed IPA.

## Non-goals (for this version)

- Admin tools: ban list, channel ACL/privileges, registered users, editing channel descriptions, user stats, audio statistics.
- Text-to-speech, audio wizard, recording, positional audio, Mumble plugins, the Mac overlay, the local control socket (`swimble-rpc`), update checker.
- Account tools beyond certificates: register, comment editing, access tokens. These come in a later update.
- App Store submission, CallKit, Live Activities, widgets, Apple Watch, Mac Catalyst.
- Rewriting the Mac UI. Mac views stay as they are.

## Anti-goals (a failure even if it technically works)

- Breaking or regressing the Mac app. The Mac build, its tests and its universal-binary release must keep passing unchanged.
- A second, diverging copy of `MumbleStore` or the models.
- Voice that drops whenever the user locks the phone or switches apps.
- A UI that is the Mac layout squeezed onto a phone: hover-only actions, right-click-only menus, tiny tap targets.

## Constraints

- AGENTS.md rules still apply: Rust does all networking, crypto and Opus. Swift does UI, Keychain and audio I/O. Bridge through uniffi plus the existing `audio_io.rs` SPSC queues. Never edit `.pbxproj`. Change `MacClient/project.yml` and run `xcodegen generate`.
- AGENTS.md must be updated. It currently says "native macOS 26 client" and describes only Mac audio and PTT. Add an iOS section; the Mac rules stay as they are.
- Deployment target: iOS/iPadOS 26.0 (Liquid Glass APIs available, matching the Mac's macOS 26 target).
- iOS architectures: `arm64` device; simulator `arm64` (add `x86_64` simulator only if cheap).
- iOS can't load outside code: the Rust `plugins` module and `native/plugin_host.cpp` must not be compiled for iOS.
- No Homebrew paths for iOS: Opus has to be cross-compiled for `iphoneos` and `iphonesimulator`.

## Approaches considered

| | Approach | Trade-off |
|---|---|---|
| **A (chosen)** | Second app target in the same Xcode project. Shared Swift lives in a folder both targets compile. Mac-only calls in `MumbleStore` go behind small interfaces. iOS views live in their own folder. | Light changes to Mac code, so the Mac build and tests are re-run. One source of truth for state and protocol. |
| B | Separate iOS project with copied code | Mac code isn't touched, but two copies of `MumbleStore` drift apart, so every fix is done twice. Rejected. |
| C | Shared code in a local Swift package (`SwimbleKit`) | Cleanest separation, but the biggest refactor up front. The Rust library has to be packaged as an XCFramework that Swift Package Manager accepts, and the Mac release scripts change. Deferred, and possibly worth doing later. |

The user picked **A**.

## Feature scope: "Talk on the go"

In scope:

1. **Server list**: saved servers (same `ServerBookmark` model), add/edit/delete, the public server browser (`MumistService` and its existing view logic, re-skinned), and opening `mumble://` links (register the URL scheme on iOS too).
2. **Connect and disconnect**, with reconnection, password prompt and the certificate trust prompt for self-signed servers (the Mac app already has this flow; port its UI).
3. **Channel tree**: browse, see who's talking, join a channel, listen-only if the Mac app supports it.
4. **Voice controls**: mute, deafen, push-to-talk (on-screen hold button) and voice activation / continuous transmission modes.
5. **Text chat**: channel and private messages, read and send. Rich text is rendered at least as well as the Mac `RichDescriptionView` handles it. Images in chat are shown if the existing code supports them.
6. **Per-user local volume and local mute** (long-press or context menu on a user).
7. **Notifications**: local notifications for messages and mentions while in the background, reusing the `EventNotificationManager` logic where possible.
8. **Settings** (iOS-specific, smaller than the Mac's): see below.
9. **Certificates**: generate, import (`.p12` from Files) and export (share sheet). Users need this to keep a registered account when switching from the Mac.

## Connections and windows

- **One server connection at a time** on iPhone and iPad (decided by the user). This is unlike the Mac, where each window/tab owns its own `MumbleStore`.
- The iOS app owns a single `MumbleStore` and a single `IOSAudioEngine` for the whole process (one `AVAudioSession`).
- Extra iPad windows (Split View / Stage Manager) show that same connection, e.g. chat in one window and channels in another. They never create a second store.
- Connecting to a different server first leaves the current one, after a confirmation if you're in a channel.
- `MumbleStore.activeStores` and the unread-badge total still work on iOS. They just always hold at most one store.

## Shared code: how the split works

New folder layout under `MacClient/`, all from one `project.yml`:

```
MacClient/
  Shared/           ← compiled into both targets
    Store/MumbleStore.swift
    Models/…
    Utils/ (MumbleURLParser, MumistService, CredentialRepository, …)
    KeychainHelper.swift
    Platform/       ← the protocols below
  Sources/          ← Mac-only (existing; Mac views, MacAudioEngine, GlobalPTT, overlay…)
  iOS/              ← iOS-only (new; views, IOSAudioEngine, app entry, Info.plist)
  Generated/        ← uniffi bindings (shared) + per-platform static libs
```

Moving files from `Sources/` to `Shared/` is a move, not a rewrite. Only the Mac-only calls inside them change.

`MumbleStore` today hard-wires these Mac pieces. Each becomes a protocol the app supplies at startup:

| Today in `MumbleStore` | Becomes | Mac implementation | iOS implementation |
|---|---|---|---|
| `MacAudioEngine(client:)` | `VoiceAudioEngine` protocol (start/stop, PTT active, temporary mute, preview, configure from settings) | `MacAudioEngine` (unchanged behavior) | `IOSAudioEngine` |
| `GlobalPTT.shared` (focus, active store) | `PushToTalkCoordinator` protocol | `GlobalPTT` | on-screen button + optional hardware |
| `NSApp.isActive`, `NSApp.dockTile.badgeLabel` | `AppPresence` protocol (is foreground, set unread badge) | NSApp-based | `UIApplication`/`UNUserNotificationCenter` badge |
| `SettingsState.shared` (75 properties, imports AppKit for appearance only) | Split: shared `VoiceSettings` values the store reads; Mac-specific bits stay in the Mac `SettingsState` | existing `SettingsState` provides them | new iOS settings model provides them |

The builder decides the exact protocol shapes, keeping them small: just the calls `MumbleStore` actually makes today.

## Rust core changes

- Put `plugins` (and the `cc` build of `native/plugin_host.cpp` in `build.rs`) and `rpc` behind `#[cfg(target_os = "macos")]`. The exported uniffi API has to be the same on both platforms, so the Swift bindings stay one file. Where a uniffi-exported function only makes sense on macOS (e.g. `start_local_control`), it stays exported on iOS but returns a "not supported" result.
- Add targets `aarch64-apple-ios` and `aarch64-apple-ios-sim`.
- `scripts/build_bridge.sh` gains an iOS mode (or a sibling `scripts/build_bridge_ios.sh`). It builds both iOS targets and produces `libmumble_core.a` per SDK. The Xcode iOS target links the right one per SDK (`LIBRARY_SEARCH_PATHS[sdk=iphoneos*]` / `[sdk=iphonesimulator*]`, or an XCFramework; the builder picks). Mac artifacts and the Mac flow stay the same.
- `scripts/build_opus.sh` gains iOS device and simulator static builds (`libopus.a`), installed to `build/opus-ios/` and `build/opus-iossim/`.
- `cargo test` against `127.0.0.1:64738` stays the protocol check. iOS changes no protocol behavior.

## iOS audio

`IOSAudioEngine` replaces `MacAudioEngine` and keeps the same bridge into `audio_io.rs` (48 kHz mono capture into Rust, playback out of Rust):

- `AVAudioSession` category `.playAndRecord`, mode `.voiceChat` (gives system echo cancellation, matching `.voiceProcessingIO` on Mac). Options: `.allowBluetoothHFP` and `.allowBluetoothA2DP` where possible, `.defaultToSpeaker` on iPhone (see settings).
- `UIBackgroundModes: [audio]` so voice continues when locked or in another app. While connected, the engine keeps running so the app stays alive in the background.
- **Reconnecting in the background** *(builder's call, approved with this doc)*: when the connection drops without the user asking, keep the audio session running while automatic reconnection retries, for up to **2 minutes**. If it hasn't reconnected by then, stop the engine, give up, and post a local notification ("Disconnected from <server>"). When the user disconnects, the engine stops right away.
- Handle `AVAudioSession.interruptionNotification` (phone call, Siri): pause capture and playback, then resume when it ends if the session was connected. Mute transmit during the interruption.
- Handle `routeChangeNotification`: restart the engine on the new route, as `restartForHardwareChange` does on Mac.
- Microphone permission: same behavior as the Mac fix in this branch's history. Check on connect, ask if undecided, and show a clear warning in the UI if it's denied.
- No input/output device picker as on Mac. iOS uses the system route picker (`AVRoutePickerView`) in the voice bar and in settings.

## Push-to-talk on iOS

- A large on-screen **hold-to-talk** button in the voice bar. Option in settings: "hold" vs "tap to toggle".
- Haptic feedback on press and release (reuse the existing `hapticFeedbackEnabled` setting).
- Not in this version: hardware buttons (volume keys), lock-screen PTT. Hold-to-talk works only while the app is in front. While locked, voice activation or continuous transmission is how you talk; settings say this clearly.

## UI and UX

Liquid Glass throughout, following AGENTS.md section 3 and `LIQUID_SKILL.md`, using the iOS 26 SwiftUI equivalents.

**iPhone (compact width)**: one stack, not a split view.

```
┌───────────────────────────────┐
│ ‹ Servers   Lounge Server  ⋯  │  ← navigation bar
├───────────────────────────────┤
│ ▾ Root                        │
│   ▾ General            (3)    │  ← channel tree; tap to join,
│      ◉ alice  (talking)       │    long-press user for volume /
│      ○ bob                    │    local mute / message
│      ○ you                    │
│   ▸ AFK                (1)    │
├───────────────────────────────┤
│ 💬 Chat (2)                   │  ← tab or bottom sheet to chat
├───────────────────────────────┤
│  ( 🎙 )  ( 🎧 )  [  HOLD  ]  ⏻ │  ← floating glass voice bar
└───────────────────────────────┘
```

- Chat opens as its own screen (or a resizable bottom sheet; the builder picks after trying both). It shows an unread count badge.
- The voice bar always floats above the content in a `GlassEffectContainer`, with the same morphing `glassEffectID` controls as the Mac HUD. The hold button is large enough to find without looking.
- Long-press menus replace right-click menus. Every action reachable on Mac by hover has a visible or long-press path.

**iPad (regular width)**: `NavigationSplitView`, channel tree in the sidebar and chat in the detail view, like the Mac. The same floating voice bar sits at the bottom of the detail view. It supports multitasking (Split View, Slide Over, Stage Manager windows) and hardware keyboards: a keyboard shortcut for PTT while the app is in front (default: hold Space when the chat field isn't focused; the builder may pick another if Space conflicts).

**Server list**: the first screen when nothing is connected. Saved servers, a "Public servers" section and "+" to add. Tap to connect.

**Connected state across apps**: when connected and backgrounded, iOS shows the system microphone-in-use indicator. Nothing more (no Live Activity in this version).

## iOS settings

Grouped `Form`, organized for touch rather than mirroring the Mac tabs:

- **Voice**: transmit mode (push-to-talk / voice activation / continuous), PTT style (hold / toggle), voice activation threshold with a live level meter, mic input volume, and **voice processing** on/off. This is the iOS form of the Mac's existing `echoCancellation` setting: `.voiceChat` vs `.default` session mode. There's no new noise-suppression feature *(builder's call)*.
- **Audio output**: output volume, speaker vs receiver default on iPhone, audio routing picker, attenuate other apps while others talk (the ducking setting).
- **Notifications**: messages, mentions, user join/leave sounds and banners.
- **Appearance**: system/light/dark.
- **Certificate**: view current, generate new, import `.p12`, export via share sheet.
- **Network**: reconnect automatically, force TCP (if the Mac has it).
- **About**: version, licenses (include `LICENSE.mumble`).

Settings values that both apps read (codec quality, VAD thresholds and the like) come from the shared settings piece. Values only the Mac has (overlay, global shortcuts, device names) don't appear on iOS.

## Build and distribution

- `project.yml` gets a `SwimbleMobile` target: `platform: iOS`, deployment 26.0, `TARGETED_DEVICE_FAMILY: "1,2"`, its own Info.plist with `NSMicrophoneUsageDescription`, `UIBackgroundModes: [audio]`, the `mumble` URL scheme, `NSLocalNetworkUsageDescription` (for LAN servers), and `NSAppTransportSecurity`. ATS doesn't affect raw TLS sockets from Rust, so drop `NSAllowsArbitraryLoads` on iOS unless a Swift `URLSession` call (e.g. the public server list) needs it.
- Bundle ID `com.swimble.Swimble.mobile` (the builder can change it if signing requires). Signing team and provisioning are set by the user. The plan documents where to put the team ID and doesn't hardcode one.
- New `scripts/build_ios.sh`: Opus (iOS) → Rust (iOS) → `xcodegen generate` → `xcodebuild archive` → `-exportArchive` with an `ExportOptions.plist` for `ad-hoc` (signed IPA) and one for `app-store-connect` (TestFlight upload).
- iOS app icon generated from the existing `Swimble.icon`.
- **Versioning** *(builder's call)*: the iOS **marketing version** (`CFBundleShortVersionString`) matches the Mac and Rust versions, and `scripts/check_versions.py` enforces that. The iOS **build number** (`CFBundleVersion`) is counted separately and goes up with every TestFlight upload, so iOS uploads never force a Mac bump.

## Verification

- Mac: `xcodebuild … -scheme Swimble build` and the existing `SwimbleTests` still pass after the shared-code move.
- iOS: `xcodebuild -scheme SwimbleMobile -destination 'platform=iOS Simulator,name=iPhone 17'` builds. Run it in the simulator, connect to the local `murmur-test` server at `127.0.0.1:64738`, join a channel, and send and receive a message. Do the same on an iPad simulator layout.
- Rust: `cargo test` still passes; `cargo build --target aarch64-apple-ios` succeeds.
- Background voice, interruptions and Bluetooth routes can only be fully checked on a real device. The plan lists them as a manual TestFlight checklist.

## CI

- **No iOS build in GitHub CI for now** (decided by the user). CI keeps building only the Mac app and the Rust core.
- The iOS build is checked locally: `scripts/build_ios.sh` plus a simulator `xcodebuild`. The plan should say to run it after any change to `MacClient/Shared/` or the Rust exports.

## Left to the builder

- Exact protocol shapes and names for the platform interfaces.
- Whether per-SDK library linking uses search-path conditions or an XCFramework.
- Chat as a pushed screen vs a bottom sheet on iPhone.
- How much of the Mac view code (row views, rich text) can be shared as-is vs rewritten for touch; prefer sharing pure-SwiftUI pieces that have no AppKit.
- Exact file moves into `Shared/`.
