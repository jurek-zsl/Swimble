# Swimble for iPhone and iPad — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a `SwimbleMobile` iOS/iPadOS 26 app target to the existing XcodeGen project. It shares `MumbleStore`, the models and the Rust core with the Mac app, and has its own touch UI, audio engine and settings, scoped to "talk on the go".

**Architecture:** Shared Swift moves from `MacClient/Sources/` to `MacClient/Shared/`, which both targets compile. Every Mac-only call `MumbleStore` makes goes through one `StorePlatform` protocol that each app installs at launch. The Rust core builds for `aarch64-apple-ios` and `aarch64-apple-ios-sim`, with plugins and the local control socket limited to macOS. iOS views, `IOSAudioEngine` and iOS settings live in `MacClient/iOS/`.

**Tech Stack:** Swift 6, SwiftUI (iOS 26 Liquid Glass), AVAudioEngine + AVAudioSession, XcodeGen, Rust (uniffi 0.32, opusic-sys bundled Opus), XCTest.

**Spec:** `docs/superpowers/specs/2026-12-04-ios-ipados-client-design.md`. Read it before any task.

## Global Constraints

- iOS/iPadOS deployment target **26.0**; `TARGETED_DEVICE_FAMILY: "1,2"`; Swift 6.0.
- Never edit `.pbxproj`: change `MacClient/project.yml`, then run `xcodegen generate` in `MacClient/`.
- Rust does all networking, crypto and Opus. Swift does UI, Keychain and audio I/O through the existing `swimble_audio_*` C bridge (`NativeAudioBridge.h`).
- The Mac app must not regress. After every task that touches `Shared/`, `Sources/`, `project.yml` or `rust-core/`, run the Mac build and tests:
  `xcodebuild -project MacClient/Swimble.xcodeproj -scheme Swimble -destination 'platform=macOS' build test`
  plus `cd rust-core && cargo test`, with Murmur at `127.0.0.1:64738`.
- **One server connection at a time** on iOS. Extra iPad windows show the same `MumbleStore`.
- Background reconnect: keep the audio session for up to **120 seconds** after an unexpected drop. Then stop the engine and post "Disconnected from <server>".
- iOS marketing version = Mac `CFBundleShortVersionString` (currently `1.3.1`). The iOS `CFBundleVersion` is counted separately, starting at `1`.
- Bundle ID `com.swimble.Swimble.mobile`. Signing team comes from the `SWIMBLE_TEAM_ID` env var and is never hardcoded.
- Not on iOS: Mumble plugins, local control socket, TTS, recording, overlay, update checker, admin modals, global hotkeys, device pickers.
- No changes to `.github/workflows/ci.yml`.
- Simulator destination used below: `'platform=iOS Simulator,name=iPhone 17'`. If that device doesn't exist, use any iPhone from `xcrun simctl list devices available`. Use `name=iPad Pro 13-inch (M5)` (or any iPad) for the iPad checks.

## Deviation from spec (decided while planning)

- **No separate iOS Opus build.** `opus 0.4` → `opusic-sys` with its default `bundled` feature compiles Opus with cmake and links it statically into `libmumble_core.a` for any target. `build_opus.sh` stays Mac-only, and the iOS target doesn't pass `-lopus`. If an iOS link fails with missing `opus_*` symbols, that assumption is wrong: stop and report.
- **Per-SDK linking uses conditional search paths** (`LIBRARY_SEARCH_PATHS[sdk=iphoneos*]` / `[sdk=iphonesimulator*]` + `-lmumble_core`), not an XCFramework.

## Review Focus

1. **A phone call or Siri interrupts you while you hold push-to-talk.** Transmission must stop and stay stopped after the interruption. It must never resume transmitting on its own. → Task 4 test `testInterruptionWhileHoldingPTTReleasesPTT`.
2. **AirPods disconnect mid-session.** Audio continues on the new route (iPhone receiver/speaker per the setting) without the user reconnecting. → Task 4 test `testRouteChangeOldDeviceUnavailableRestartsEngine`.
3. **Microphone permission denied.** Connecting still works listen-only, and the voice bar shows a persistent "Microphone access is off" banner with a button to open Settings. → Task 7 test `testMicDeniedShowsBannerAndStillConnects` (view-model level).
4. **The app is backgrounded while the PTT button is held** (finger lands on the notification shade). PTT must be released when the scene leaves `.active`. → Task 7 test `testScenePhaseInactiveReleasesPTT`.
5. **A `mumble://` link opens while you're connected to another server.** The user is asked first. Confirming leaves the current server, then connects. Cancelling changes nothing. → Task 6 test `testOpeningLinkWhileConnectedRequiresConfirmation`.

---

### Task 1: Rust core builds for iOS

**Files:**
- Modify: `rust-core/build.rs`, `rust-core/src/plugins.rs`, `rust-core/src/rpc.rs`
- Create: `scripts/build_bridge_ios.sh`

**Interfaces:**
- Produces: `MacClient/Generated/ios/libmumble_core.a` (arm64 device) and `MacClient/Generated/iossim/libmumble_core.a` (arm64 simulator). The uniffi bindings in `MacClient/Generated/` are unchanged and shared.
- Produces: on non-macOS targets, `PositionalPlugin::load(path)` returns `Err("Plugins are not supported on this platform".into())` and `start_local_control()` returns `"Local control is not supported on this platform"`. The exported uniffi API surface is identical on all targets.

- [ ] **Step 1:** In `build.rs`, compile `native/plugin_host.cpp` only when `CARGO_CFG_TARGET_OS == "macos"` (read the env var; `cfg!` in build scripts reflects the host).
- [ ] **Step 2:** In `plugins.rs`, put the `extern "C"` block and the real `load`/`read` behind `#[cfg(target_os = "macos")]`. Add `#[cfg(not(target_os = "macos"))]` versions with the error above (`read` returns `None`). Keep the existing test macOS-only.
- [ ] **Step 3:** In `rpc.rs`, make `start_local_control` return the unsupported string on `not(target_os = "macos")`. `take_local_commands` returns an empty `Vec`.
- [ ] **Step 4:** Run `cd rust-core && cargo test`. Expected: all pass (macOS behavior unchanged).
- [ ] **Step 5:** Write `scripts/build_bridge_ios.sh`: `rustup target add aarch64-apple-ios aarch64-apple-ios-sim`, set `IPHONEOS_DEPLOYMENT_TARGET=26.0`, `cargo build --release --lib --target` for each, copy each `libmumble_core.a` to `MacClient/Generated/ios/` and `MacClient/Generated/iossim/`, then run `xcodegen generate` in `MacClient/`. It must not touch the Mac artifacts or regenerate bindings.
- [ ] **Step 6:** Run `./scripts/build_bridge_ios.sh`, then `lipo -info MacClient/Generated/ios/libmumble_core.a MacClient/Generated/iossim/libmumble_core.a`. Expected: both show `arm64`. Then `otool -l MacClient/Generated/iossim/libmumble_core.a | grep -m1 -A4 LC_BUILD_VERSION`. Expected: `platform 7` (simulator).
- [ ] **Step 7:** Mac check (Global Constraints), then commit: `git commit -m "Build rust-core for iOS; plugins and local control are macOS-only"`.

### Task 2: Move shared Swift and introduce `StorePlatform`

**Files:**
- Create: `MacClient/Shared/Platform/StorePlatform.swift`, `MacClient/Shared/Platform/VoiceAudioEngine.swift`, `MacClient/Shared/Platform/StoreSettings.swift`, `MacClient/Shared/Models/SettingsEnums.swift`
- Move (`git mv`, contents unchanged except as listed): `Sources/Store/MumbleStore.swift` → `Shared/Store/`; `Sources/Models/{ChannelTreeNode,ClientPreferences,MumistServer,ServerBookmark}.swift` → `Shared/Models/`; `Sources/Utils/{MumbleURLParser,MumistService,CredentialRepository}.swift` → `Shared/Utils/`; `Sources/KeychainHelper.swift` → `Shared/`; `Sources/Audio/{AudioRecorder.swift,NativeAudioBridge.h}` → `Shared/Audio/`
- Create: `MacClient/Sources/Platform/MacStorePlatform.swift`
- Modify: `MumbleStore.swift`, `SettingsState.swift` (enums move out; conform to `StoreSettings`; `apply(to:)` uses `store.macAudioEngine`), `App.swift` (install platform), Mac views that use `store.audioEngine.<Mac-only member>` or `store.globalPTT`, `project.yml` (Mac target sources += `Shared`; bridging header path)
- Test: `MacClient/Tests/StorePlatformTests.swift`

**Interfaces:**
- Produces (exact; later tasks depend on these names). Match `MumbleStore`'s existing actor isolation:
```swift
public protocol VoiceAudioEngine: AnyObject {
    var isMuted: Bool { get set }
    var activeVoiceTargetId: UInt8? { get set }
    var isTransmitting: Bool { get }
    var onTransmissionChanged: (@Sendable (Bool) -> Void)? { get set }
    func start() throws
    func stop()
    func setPushToTalkActive(_ active: Bool)
    func setTemporaryMute(_ muted: Bool)
}
public protocol StoreSettings: AnyObject {
    var autoConnectLastUsedServer: Bool { get set }   // keep existing types
    var maxChatBlockCount: Int { get }
    var userSort: UserSortMode { get }
    var filterHidesEmptyChannels: Bool { get }
    var reconnectAutomatically: Bool { get }
    var includeUnreadCountInTaskbar: Bool { get }
    var idleActionType: IdleActionType { get }
    var idleActionTimeoutMinutes: Int { get }
    var undoIdleActionOnActivity: Bool { get }
    var hapticFeedbackEnabled: Bool { get }
    var clearUserCommentsOnExit: Bool { get }
    var clearChatWindowOnExit: Bool { get }
    func saveToUserDefaults()
    func apply(to store: MumbleStore)
}
public protocol StorePlatform: AnyObject {
    var settings: any StoreSettings { get }
    var isAppActive: Bool { get }
    var pttFocusedStore: MumbleStore? { get }
    func makeAudioEngine(client: MumbleClient) -> any VoiceAudioEngine
    func focusPTT(on store: MumbleStore?)
    func setUnreadBadge(_ count: Int?)
    func performHaptic()
    func dispatchEvent(eventName: String, detail: String, store: MumbleStore,
                       ttsOverride: String?, soundNameOverride: String?)
    func playWhisperCue()
    func playPrioritySpeakerCue(isActive: Bool)
    func speak(_ text: String)
}
extension MumbleStore { public static var platform: (any StorePlatform)! }  // set once at launch, before any store exists
```
  Use the property types that `SettingsState` already declares where they differ from the comments above. `MumbleStore.audioEngine` becomes `(any VoiceAudioEngine)!`. `MumbleStore.globalPTT` is removed. Mac code reaches Mac-only engine members through `extension MumbleStore { var macAudioEngine: MacAudioEngine { audioEngine as! MacAudioEngine } }` in `Sources/Platform/MacStorePlatform.swift`, and `GlobalPTT.shared` directly.
- Every `SettingsState.shared.X`, `NSApp.*`, `GlobalPTT.shared.*`, `NSHapticFeedbackManager`, `EventNotificationManager.shared.dispatch`, `SoundManager.shared.*` and `TTSEngine.shared.*` call in `MumbleStore.swift` goes through `MumbleStore.platform`. After this task, `grep -nE "SettingsState|NSApp|GlobalPTT|NSHaptic|EventNotificationManager|SoundManager|TTSEngine|MacAudioEngine" MacClient/Shared -r` returns nothing.
- `MacStorePlatform` forwards each requirement to the existing Mac singleton with today's behavior (`setUnreadBadge` sets `NSApp.dockTile.badgeLabel`).

- [ ] **Step 1: Write the failing test** `StorePlatformTests.testStoreUsesInjectedPlatform`. Install a `FakePlatform` (records calls; `makeAudioEngine` returns a `FakeEngine`), create `MumbleStore()`, and assert `store.audioEngine is FakeEngine`. Call `store.updateDockBadge()` with `includeUnreadCountInTaskbar = true` and zero unread, and assert `fake.badgeCalls == [nil]`. Restore `MacStorePlatform()` in `tearDown`.
- [ ] **Step 2:** Run `xcodebuild … -scheme Swimble -destination 'platform=macOS' test -only-testing:SwimbleTests/StorePlatformTests`. Expected: compile failure (`StorePlatform` not found).
- [ ] **Step 3:** Do the moves (`git mv`), add the protocols, `MacStorePlatform`, the enum move and the `MumbleStore` rewiring. Set `MumbleStore.platform = MacStorePlatform()` in the Mac `App` initializer. Add `Shared` to the Mac target sources and point `SWIFT_OBJC_BRIDGING_HEADER` at `Shared/Audio/NativeAudioBridge.h`. Run `xcodegen generate`.
- [ ] **Step 4:** Run the grep above. Expected: no output. Run the new test. Expected: PASS.
- [ ] **Step 5:** Full Mac check (Global Constraints). Expected: build succeeds, all existing `SwimbleTests` pass, `cargo test` passes. Launch the Mac app, connect to `127.0.0.1:64738`, talk with PTT, mute/deafen, and see the Dock badge on an unread message (manual smoke test; note the result in the commit message).
- [ ] **Step 6: Commit** `git commit -m "Move shared store and models to MacClient/Shared behind StorePlatform"`.

### Task 3: `SwimbleMobile` target that builds and launches

**Files:**
- Modify: `MacClient/project.yml`
- Create: `MacClient/iOS/Info.plist` (via project.yml `info:`), `MacClient/iOS/SwimbleMobileApp.swift`, `MacClient/iOS/Platform/IOSStorePlatform.swift`, `MacClient/iOS/Settings/IOSSettings.swift` (minimal `StoreSettings` conformance, defaults only; finished in Task 5), `MacClient/iOS/Audio/IOSAudioEngine.swift` (stub conforming to `VoiceAudioEngine`; finished in Task 4), `MacClient/iOS/Resources/` (app icon from `Resources/Swimble.icon`)
- Create: `MacClient/iOSTests/SmokeTests.swift`

**Interfaces:**
- Produces: target `SwimbleMobile` (platform iOS, sources `Shared` + `iOS` + `Generated/mumble_core.swift`), test target `SwimbleMobileTests` (sources `iOSTests`, host `SwimbleMobile`), scheme `SwimbleMobile`.
- Produces: `@main struct SwimbleMobileApp: App` owning one `@State var store: MumbleStore`, created after `MumbleStore.platform = IOSStorePlatform()`. It's injected into every scene with `.environment(store)`.
- Info.plist keys (exact): `CFBundleDisplayName: Swimble`, `CFBundleShortVersionString: "1.3.1"`, `CFBundleVersion: "1"`, `NSMicrophoneUsageDescription: "Swimble needs the microphone so you can talk in voice channels."`, `NSLocalNetworkUsageDescription: "Swimble connects to Mumble servers on your local network."`, `UIBackgroundModes: [audio]`, `CFBundleURLTypes` with scheme `mumble`, `UIApplicationSupportsMultipleScenes: true`, `UILaunchScreen: {}`. No `NSAllowsArbitraryLoads`.
- Build settings: `PRODUCT_BUNDLE_IDENTIFIER: com.swimble.Swimble.mobile`, `IPHONEOS_DEPLOYMENT_TARGET: "26.0"`, `TARGETED_DEVICE_FAMILY: "1,2"`, `DEVELOPMENT_TEAM: "$(SWIMBLE_TEAM_ID)"`, `CODE_SIGN_STYLE: Automatic`, the same `SWIFT_INCLUDE_PATHS` / modulemap flags / bridging header as Mac, `"LIBRARY_SEARCH_PATHS[sdk=iphoneos*]": $(PROJECT_DIR)/Generated/ios`, `"LIBRARY_SEARCH_PATHS[sdk=iphonesimulator*]": $(PROJECT_DIR)/Generated/iossim`, `OTHER_LDFLAGS: [-lmumble_core, -lc++, -lresolv]`. Frameworks: AVFoundation, AudioToolbox, Security, SystemConfiguration.

- [ ] **Step 1: Write the failing test** `SmokeTests.testPlatformInstalledAndStoreCreates`: assert `MumbleStore.platform is IOSStorePlatform`, and that `MumbleStore().audioEngine is IOSAudioEngine`.
- [ ] **Step 2:** Run `xcodebuild -project MacClient/Swimble.xcodeproj -scheme SwimbleMobile -destination 'platform=iOS Simulator,name=iPhone 17' test`. Expected: fails (scheme doesn't exist).
- [ ] **Step 3:** Add the targets and scheme to `project.yml`, the files above, and a placeholder root view ("Swimble" title). `IOSStorePlatform`: `isAppActive` from `UIApplication.shared.applicationState == .active`; `setUnreadBadge` via `UNUserNotificationCenter.current().setBadgeCount`; `performHaptic` via `UIImpactFeedbackGenerator(style: .light)`; `speak` is a no-op; `focusPTT` / `pttFocusedStore` keep a weak reference; `dispatchEvent` and the cues are no-ops (finished in Task 10). Run `xcodegen generate`.
- [ ] **Step 4:** Run the test again. Expected: PASS. Also build for device without signing: `xcodebuild -scheme SwimbleMobile -destination 'generic/platform=iOS' CODE_SIGNING_ALLOWED=NO build`. Expected: `BUILD SUCCEEDED`.
- [ ] **Step 5:** Mac check, then commit `git commit -m "Add SwimbleMobile iOS target"`.

### Task 4: `IOSAudioEngine`: session, interruptions, routes, background reconnect

**Files:**
- Create: `MacClient/iOS/Audio/AudioSessionPolicy.swift` (pure logic), `MacClient/iOS/Audio/IOSAudioEngine.swift` (finish)
- Test: `MacClient/iOSTests/AudioSessionPolicyTests.swift`

**Interfaces:**
- Produces:
```swift
enum AudioSessionEvent { case interruptionBegan, interruptionEnded(shouldResume: Bool),
    routeChanged(reason: AVAudioSession.RouteChangeReason), connectionLost(at: Date),
    reconnected, userDisconnected, tick(now: Date) }
enum AudioSessionAction: Equatable { case releasePTT, muteTransmit, unmuteTransmit, pause, resume,
    restartEngine, stopEngine, notifyDisconnected }
struct AudioSessionPolicy {
    static let backgroundReconnectWindow: TimeInterval = 120
    var isConnected: Bool; var isPTTHeld: Bool; var wasMutedBeforeInterruption: Bool
    mutating func handle(_ event: AudioSessionEvent) -> [AudioSessionAction]
}
final class IOSAudioEngine: VoiceAudioEngine   // init(client: MumbleClient)
    var voiceProcessingEnabled: Bool; var preferSpeaker: Bool; var outputVolume: Float
    var micGain: Float; var transmitMode: TransmitMode; var vadThresholdDb: Float
    private(set) var inputLevelDb: Float      // for the VAD meter
```
- `IOSAudioEngine` configures `AVAudioSession.sharedInstance()` with `.playAndRecord`, mode `.voiceChat` (or `.default` when `voiceProcessingEnabled == false`), options `[.allowBluetoothHFP, .allowBluetoothA2DP]` plus `.defaultToSpeaker` when `preferSpeaker`. It captures and plays through `swimble_audio_capture` / `swimble_audio_playback` / `swimble_audio_active` exactly as `MacAudioEngine` does (48 kHz; same handle lifecycle). It observes interruption, route-change and media-services-reset notifications, feeds them to the policy and carries out the actions. VAD and continuous transmission follow the Mac engine's logic, ported rather than shared.

- [ ] **Step 1: Write the failing tests** in `AudioSessionPolicyTests`:
  - `testInterruptionWhileHoldingPTTReleasesPTT`: connected with PTT held, `.interruptionBegan` → contains `.releasePTT`, `.muteTransmit`, `.pause`. Then `.interruptionEnded(shouldResume: true)` → contains `.resume`, does **not** contain `.unmuteTransmit` if `wasMutedBeforeInterruption`, and `isPTTHeld == false`.
  - `testInterruptionEndedRestoresUnmutedState`: not muted before → `.interruptionEnded(shouldResume: true)` contains `.unmuteTransmit`, `.resume`.
  - `testRouteChangeOldDeviceUnavailableRestartsEngine`: `.routeChanged(reason: .oldDeviceUnavailable)` while connected → `[.restartEngine]`. Same event while disconnected → `[]`.
  - `testBackgroundReconnectGivesUpAfter120s`: `.connectionLost(at: t0)`, then `.tick(now: t0+119)` → `[]`, then `.tick(now: t0+120)` → `[.stopEngine, .notifyDisconnected]`, and later ticks → `[]`.
  - `testReconnectWithinWindowKeepsEngine`: `.connectionLost(at: t0)`, `.reconnected`, `.tick(now: t0+500)` → `[]`.
  - `testUserDisconnectStopsImmediately`: `.userDisconnected` → `[.stopEngine]` (no notification).
- [ ] **Step 2:** Run `xcodebuild … -scheme SwimbleMobile … test -only-testing:SwimbleMobileTests/AudioSessionPolicyTests`. Expected: compile failure.
- [ ] **Step 3:** Implement `AudioSessionPolicy`, then `IOSAudioEngine` on top of it. Connect `connectionLost` / `reconnected` / `userDisconnected` from the store's connection status changes, using `isUserInitiatedDisconnect` to tell a user disconnect from a dropped connection. A 1-second timer sends `.tick` only while the policy is in the reconnect window. `.notifyDisconnected` calls `MumbleStore.platform.dispatchEvent(eventName: "Disconnected", …)`.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Simulator check: run the app, connect to `127.0.0.1:64738` (temporary debug connect is fine until Task 6), and confirm `connectionStatus == .connected` and that audio from a second client (Mac app) plays. Record the result in the commit message.
- [ ] **Step 6: Commit** `git commit -m "iOS audio engine with interruption, route and background reconnect policy"`.

### Task 5: iOS settings model and Settings screen

**Files:**
- Modify: `MacClient/iOS/Settings/IOSSettings.swift`
- Create: `MacClient/iOS/Settings/SettingsView.swift`
- Test: `MacClient/iOSTests/IOSSettingsTests.swift`

**Interfaces:**
- Produces: `@Observable final class IOSSettings: StoreSettings`, persisted in `UserDefaults` under keys prefixed `Swimble_iOS_`. Extra iOS properties (exact names): `transmitMode: TransmitMode` (default `.pushToTalk`), `pttStyle: PTTStyle` (`.hold` / `.toggle`, default `.hold`), `vadThresholdDb: Float` (default `-45`), `micGain: Float` (default `1.0`), `voiceProcessingEnabled: Bool` (default `true`), `outputVolume: Float` (default `1.0`), `preferSpeaker: Bool` (default `true`), `duckOtherAudio: Bool` (default `false`), `notifyMessages: Bool` (default `true`), `notifyMentionsOnly: Bool` (default `false`), `playJoinLeaveSounds: Bool` (default `true`), `appearance: AppearanceSetting` (`.system/.light/.dark`), `reconnectAutomatically` (default `true`), `forceTCP: Bool` (default `false`).
- `apply(to:)` pushes the audio values into `store.audioEngine as? IOSAudioEngine`, calls `store.client?.configureNetwork(forceTcp:hideOs:osVersion:)` and rebuilds the channel tree. It does not touch Mac-only settings.
- `SettingsView`: grouped `Form` with the sections Voice, Audio Output, Notifications, Appearance, Certificate (row linking to Task 9's screen), Network, About (version + `LICENSE.mumble`), in that order. It includes a live mic level meter beside the VAD slider (`IOSAudioEngine.inputLevelDb`), an `AVRoutePickerView` row, and the footer under transmit mode: "With the screen locked, use Voice Activation or Continuous — push-to-talk needs the app open."

- [ ] **Step 1: Write the failing tests** `testDefaults` (every default above) and `testRoundTrip` (set each, create a new `IOSSettings` on the same `UserDefaults(suiteName:)`, and assert equal). `IOSSettings.init(defaults: UserDefaults = .standard)`.
- [ ] **Step 2:** Run → compile fail. **Step 3:** Implement. **Step 4:** Run → PASS.
- [ ] **Step 5:** Simulator: open Settings, toggle each control and relaunch; values persist.
- [ ] **Step 6: Commit** `git commit -m "iOS settings"`.

### Task 6: Server list, connect flow and `mumble://` links

**Files:**
- Create: `MacClient/iOS/Servers/ServerListView.swift`, `ServerEditView.swift`, `PublicServersView.swift`, `ConnectFlow.swift` (view model), `MacClient/iOS/Servers/TrustCertificateSheet.swift`, `PasswordPromptSheet.swift`
- Test: `MacClient/iOSTests/ConnectFlowTests.swift`

**Interfaces:**
- Consumes: `MumbleStore` bookmark API, `MumbleURLParser`, `MumistService` (shared), and the store's existing password / untrusted-certificate state that the Mac `ServerConnectSheet` uses.
- Produces: `@Observable final class ConnectFlow { init(store: MumbleStore); func connect(to bookmark: ServerBookmark); func open(url: URL); var pendingSwitch: PendingSwitch?; func confirmSwitch(); func cancelSwitch() }`. `PendingSwitch` holds the target and the current server name for the alert text: "Leave <current> and connect to <target>?"
- The root view shows `ServerListView` when `connectionStatus == .disconnected`, otherwise the connected screen (Task 7). `.onOpenURL` → `ConnectFlow.open(url:)`.
- The public list re-uses `MumistService` and shows name, country and user count with search. Touch layout, not a port of the Mac view.

- [ ] **Step 1: Write the failing tests:** `testConnectWhenIdleConnectsImmediately` (fake store state disconnected → no `pendingSwitch`, connect requested once) and `testOpeningLinkWhileConnectedRequiresConfirmation` (connected → `pendingSwitch != nil`, no connect yet; `cancelSwitch()` → still connected to original, `pendingSwitch == nil`; repeat and `confirmSwitch()` → disconnect then connect to the link's host/port/user). Drive the store through a small `ConnectingStore` protocol that `MumbleStore` conforms to in `ConnectFlow.swift`, so tests use a fake.
- [ ] **Step 2:** Run → fail. **Step 3:** Implement the view model and views. **Step 4:** Run → PASS.
- [ ] **Step 5:** Simulator: add `127.0.0.1:64738`, connect, accept the self-signed cert prompt, disconnect, then reconnect without a prompt. Open `xcrun simctl openurl booted "mumble://127.0.0.1:64738/"` while connected → alert appears.
- [ ] **Step 6: Commit** `git commit -m "iOS server list, connect flow and mumble:// links"`.

### Task 7: Connected screen: channel tree, voice bar, PTT (iPhone + iPad)

**Files:**
- Create: `MacClient/iOS/Connected/ConnectedRootView.swift` (size-class switch), `ChannelTreeView.swift`, `UserRowMenu.swift`, `VoiceBar.swift`, `VoiceBarModel.swift`
- Test: `MacClient/iOSTests/VoiceBarModelTests.swift`

**Interfaces:**
- Produces: `@Observable final class VoiceBarModel { init(store: MumbleStore, settings: IOSSettings); func pttPressed(); func pttReleased(); func scenePhaseChanged(_ phase: ScenePhase); func toggleMute(); func toggleDeafen(); var micPermission: MicPermissionState; var showsMicBanner: Bool }`.
- Compact width: `NavigationStack` with the channel tree, a "Chat" toolbar button with an unread badge (pushes Task 8's view), and `VoiceBar` pinned via `.safeAreaInset(edge: .bottom)`. Regular width: `NavigationSplitView` (sidebar = channel tree, detail = chat) with `VoiceBar` at the bottom of the detail. Extra scenes render the same `ConnectedRootView` with the shared store.
- `VoiceBar`: `GlassEffectContainer(spacing: 14)` holding mute, deafen, PTT (≥ 72 pt tall, hold or toggle per `pttStyle`, hidden when `transmitMode != .pushToTalk`, replaced by a talking indicator), an `AVRoutePickerView` and disconnect. Each control gets `.glassEffect(.regular.tint(…).interactive(), in: .capsule/.circle)` and `.glassEffectID(_, in: glassNamespace)`. Haptic on PTT press and release when `hapticFeedbackEnabled`.
- Tree: tap a channel to join. Long-press a user → menu: local volume slider (sheet), local mute, send private message. Talking state uses the shared tree model (`ChannelTreeNode`).
- iPad hardware keyboard: hold Space to talk (`.onKeyPress(.space, phases: [.down, .up])`) when the chat field isn't focused.
- Microphone: on connect, check `AVAudioApplication.shared.recordPermission`, request it if undetermined, and connect anyway. When denied, `showsMicBanner == true` and the banner shows "Microphone access is off" plus an "Open Settings" button (`UIApplication.openSettingsURLString`).

- [ ] **Step 1: Write the failing tests:** `testHoldPTTTransmitsOnlyWhileHeld` (press → engine `setPushToTalkActive(true)`; release → `false`), `testTogglePTTStyle` (press, release → still active; press again → inactive), `testScenePhaseInactiveReleasesPTT` (held, `.inactive` → `setPushToTalkActive(false)`), `testMicDeniedShowsBannerAndStillConnects` (permission `.denied` → `showsMicBanner`, connect still requested). Use a `FakeEngine: VoiceAudioEngine`.
- [ ] **Step 2:** Run → fail. **Step 3:** Implement the model, then the views. **Step 4:** Run → PASS.
- [ ] **Step 5:** Simulator iPhone and iPad: join channels, talk to the Mac client both directions, mute/deafen, check that the long-press volume works, check iPad split layout and a second window via Stage Manager showing the same connection. Take screenshots for the PR.
- [ ] **Step 6: Commit** `git commit -m "iOS connected screen with Liquid Glass voice bar"`.

### Task 8: Chat

**Files:**
- Create: `MacClient/iOS/Chat/ChatView.swift`, `ChatComposer.swift`
- Test: `MacClient/iOSTests/ChatViewModelTests.swift` (only if a view model is extracted; otherwise skip tests and verify in the simulator)

**Interfaces:**
- Consumes: the store's existing chat message list and send API (the ones `ChatAndActivityView` uses). Reuse `RichDescriptionView` from `Sources/Views/Components/` by moving it to `Shared/Views/` if it has no AppKit. Otherwise write an `AttributedString`-based iOS renderer.
- Produces: `ChatView(store:)` showing channel and private messages, a composer pinned above the keyboard, a target picker (current channel / user from a long-press "Message" action), and marking messages read while visible (clears the badge through the store's existing unread logic).

- [ ] **Step 1:** Implement. **Step 2:** Simulator: send and receive with the Mac client in a channel and privately; check the unread badge on the iPhone "Chat" button, and that rich text and links render (links open in Safari).
- [ ] **Step 3:** Mac check if anything moved to `Shared/`. **Commit** `git commit -m "iOS chat"`.

### Task 9: Certificates: generate, import `.p12`, export

**Files:**
- Create: `MacClient/iOS/Settings/CertificateView.swift`
- Possibly move to `Shared/`: the non-UI parts of `Sources/Views/Modals/CertificateWizardModal.swift` (import/export/generate calls) as `Shared/Utils/CertificateActions.swift`
- Test: `MacClient/Tests/CertificateActionsTests.swift` (Mac host, since it's shared code)

**Interfaces:**
- Produces: `enum CertificateActions { static func importP12(data: Data, password: String) throws -> ClientIdentity; static func exportP12(_ identity: ClientIdentity, password: String) throws -> Data; static func generate(name: String) throws -> ClientIdentity }`. These wrap the existing Rust `rcgen` / p12 exports the Mac wizard already calls. Keychain storage goes through `KeychainHelper` as today.
- iOS UI: shows the current fingerprint; "Generate New" (with a warning that it replaces the identity); "Import" via `.fileImporter(allowedContentTypes: [.pkcs12])` then a password prompt; "Export" writes a temp `.p12` and opens `ShareLink`.

- [ ] **Step 1: Write the failing test** `testExportThenImportRoundTripsFingerprint`: generate, export with password "pw", import with "pw", and compare fingerprints equal. Importing with "wrong" throws.
- [ ] **Step 2:** Run on the Mac scheme → fail. **Step 3:** Extract `CertificateActions`, make the Mac wizard call it, build the iOS view. **Step 4:** Run → PASS. Mac check.
- [ ] **Step 5:** Simulator: export from the Mac app, AirDrop or drag the file into the simulator's Files, import, connect, and confirm the server sees the same registered user.
- [ ] **Step 6: Commit** `git commit -m "Certificate import/export on iOS"`.

### Task 10: Notifications, sounds and badge on iOS

**Files:**
- Modify: `MacClient/iOS/Platform/IOSStorePlatform.swift`
- Create: `MacClient/iOS/Platform/IOSEventNotifier.swift`
- Test: `MacClient/iOSTests/IOSEventNotifierTests.swift`

**Interfaces:**
- Produces: `struct IOSEventNotifier { func decide(eventName: String, detail: String, isAppActive: Bool, settings: IOSSettings, myName: String) -> NotifierDecision }` with `enum NotifierDecision: Equatable { case none, sound(SystemSoundID), banner(title: String, body: String) }`. `IOSStorePlatform.dispatchEvent` carries out the decision (`AudioServicesPlaySystemSound`, `UNUserNotificationCenter` request). Ask for notification permission the first time a connection succeeds.
- Rules: in the background, "Text message received" / "Private text message received" → banner when `notifyMessages` (if `notifyMentionsOnly`, only when `detail` contains `myName`, case-insensitive). "Disconnected" → banner always in the background. In the foreground: join/leave → sound when `playJoinLeaveSounds`; messages → sound only. Whisper and priority-speaker cues → short system sounds.

- [ ] **Step 1: Write the failing tests** covering each rule above, plus `testMentionsOnlyIgnoresOtherMessages` and `testDisconnectedBannerInBackground`.
- [ ] **Step 2:** Run → fail. **Step 3:** Implement. **Step 4:** Run → PASS.
- [ ] **Step 5:** Simulator: background the app, send a message from the Mac client → banner appears, and the app icon badge shows the unread count.
- [ ] **Step 6: Commit** `git commit -m "iOS notifications and badge"`.

### Task 11: Signed IPA / TestFlight script, versions, docs

**Files:**
- Create: `scripts/build_ios.sh`, `scripts/ExportOptions-adhoc.plist`, `scripts/ExportOptions-testflight.plist`, `docs/ios-device-checklist.md`
- Modify: `scripts/check_versions.py`, `AGENTS.md`, `README.md`, `scripts/RELEASING.md`

**Interfaces:**
- `scripts/build_ios.sh [adhoc|testflight]`: requires `SWIMBLE_TEAM_ID` (fails with a clear message if unset). Takes an optional `SWIMBLE_IOS_BUILD` (defaults to the current `CFBundleVersion` in project.yml) and passes it to `xcodebuild` as `CURRENT_PROJECT_VERSION=`. Steps: `build_bridge_ios.sh` → `xcodebuild archive -scheme SwimbleMobile -destination 'generic/platform=iOS' -archivePath build/ios/Swimble.xcarchive DEVELOPMENT_TEAM=$SWIMBLE_TEAM_ID` → `xcodebuild -exportArchive -exportOptionsPlist scripts/ExportOptions-<mode>.plist -exportPath build/ios/<mode>`. The `testflight` options plist uses `method: app-store-connect`, `destination: upload`. The `adhoc` plist uses `method: release-testing`. Both use `signingStyle: automatic`.
- `check_versions.py`: also asserts that the `SwimbleMobile` `CFBundleShortVersionString` in `project.yml` equals the Mac/Rust version. It doesn't compare `CFBundleVersion`.
- `AGENTS.md`: add a "5. iOS/iPadOS target" section with the target name, the `Shared/` rule (no AppKit/UIKit in `Shared/`; Mac-only calls go through `StorePlatform`), the iOS build commands, "one connection at a time", "no iOS in CI; run `build_bridge_ios.sh` + a simulator build after changing `Shared/` or Rust exports". Update the opening line to say the app is for macOS and iOS/iPadOS.
- `docs/ios-device-checklist.md`: manual TestFlight checks: lock screen mid-call (voice continues), phone call interruption, Siri, AirPods connect/disconnect, CarPlay if available, Wi-Fi↔cellular handoff (reconnects within 120 s or notifies), speaker vs receiver setting, mic permission denied, background message notification.

- [ ] **Step 1:** Run `python3 scripts/check_versions.py` after temporarily setting the iOS version to `9.9.9` in project.yml. Expected: FAIL naming SwimbleMobile. Revert.
- [ ] **Step 2:** Implement the script changes. Run `check_versions.py`. Expected: PASS.
- [ ] **Step 3:** Run `SWIMBLE_TEAM_ID=<user's team> ./scripts/build_ios.sh adhoc`. Expected: `build/ios/adhoc/Swimble.ipa` exists (needs the user's team ID; if unavailable, run with `CODE_SIGNING_ALLOWED=NO` archive only and leave export to the user).
- [ ] **Step 4:** Final checks: Mac build + tests, `cargo test`, `xcodebuild -scheme SwimbleMobile test` on iPhone and iPad simulators.
- [ ] **Step 5: Commit** `git commit -m "iOS build/export script, version check, docs"`.
