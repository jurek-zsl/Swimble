<p align="center">
  <img src="assets/swimble-banner/Swimble-Banner.png" alt="Swimble — Mumble voice chat. Native to Mac, iPhone and iPad." width="700"/>
</p>

<p align="center">
  <a href="https://github.com/jurek-zsl/Swimble/releases/latest"><img src="https://img.shields.io/github/v/release/jurek-zsl/Swimble?label=release" alt="Latest release"></a>
  <a href="https://github.com/jurek-zsl/Swimble/actions/workflows/ci.yml?query=branch%3Amain"><img src="https://github.com/jurek-zsl/Swimble/actions/workflows/ci.yml/badge.svg?branch=main" alt="Build and test"></a>
  <a href="#requirements-and-installation"><img src="https://img.shields.io/badge/macOS-26%2B-blue" alt="macOS 26 or later"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT License"></a>
</p>

**Swimble** is a native macOS, iOS and iPadOS client for standard Mumble voice servers. SwiftUI provides the interface and audio hardware integration; Rust implements the Mumble protocol, encrypted voice transport, Opus processing, and playback buffering.

**[Download](https://github.com/jurek-zsl/Swimble/releases/latest)** · [Screenshots and video](MEDIA.md) · [Get help](SUPPORT.md) · [Report a bug or suggest a feature](https://github.com/jurek-zsl/Swimble/issues/new/choose) · [Contribute](CONTRIBUTING.md)

| Using Swimble | Building on it |
| --- | --- |
| [Installation](#requirements-and-installation) | [Contributing: build, test, translate](CONTRIBUTING.md) |
| [iPhone and iPad (beta)](#swimble-for-iphone-and-ipad-beta) | [Architecture](#architecture) |
| [Capabilities](#capabilities) and [Mac extras](#made-for-the-mac) | [Writing plugins](PLUGINS.md) |
| [Audio](#audio-configuration), [positional audio](#positional-audio-and-game-plugins), [plugins](#plugins) | [Backlog](TO-DO.md) |
| [Shortcuts and command line](#shortcuts-and-local-control) | [Making a release](scripts/RELEASING.md) |
| [Compatibility](#compatibility) and [differences from Mumble](#differences-from-the-original-client) | [Release history](https://github.com/jurek-zsl/Swimble/releases) |
| [Security and identity](#security-and-identity) | [Reporting a vulnerability](SECURITY.md) |

## Requirements and installation

- Apple Silicon or Intel Mac running macOS 26 or later. Release builds are universal.
- A standard Murmur server. No server extensions are required.
- Microphone permission for capture; Accessibility permission for global shortcuts.

Download the DMG, open it, and drag **Swimble** to **Applications**. The installer includes Opus, its license, a background image, and an Applications shortcut. Homebrew is not required to run the application.

Or with Homebrew:

```sh
brew tap jurek-zsl/swimble https://github.com/jurek-zsl/Swimble
brew install --cask swimble
```

From 1.8 on, Swimble installs its own updates: **Swimble ▸ Check for Updates…**. It only accepts a notarized app signed by the same developer.

Published builds (1.3.1 and later) are signed with a Developer ID and notarized by Apple, with the ticket stapled, so they open without Gatekeeper warnings. Each release includes a SHA-256 checksum. Signing and notarization are described in the [release instructions](scripts/RELEASING.md).

## Swimble for iPhone and iPad (beta)

An iOS and iPadOS 26 app built from the same SwiftUI and Rust core, for talking on the go. It is a beta and connects to one server at a time.

- Server list, public directory and `mumble://` links; channel tree with per-user volume; mute, deafen, push-to-talk and voice activation.
- Background audio with call, Siri and route-change handling; text chat; notifications and icon badge.
- Certificate generate, import and export (`.p12`), so a registered account on your Mac follows you to your phone.

**Install:** download `Swimble-<version>-ios-unsigned.ipa` from the [latest release](https://github.com/jurek-zsl/Swimble/releases/latest). The IPA is unsigned, so install it with a sideloader such as SideStore or LiveContainer, which re-signs it with your own Apple ID. TestFlight is planned.

**Build it yourself:**

```sh
./scripts/build_ios.sh unsigned                                          # sideloadable IPA
SWIMBLE_TEAM_ID=<your Apple team ID> ./scripts/build_ios.sh testflight   # or: adhoc
```

See [scripts/RELEASING.md](scripts/RELEASING.md) for the release steps and [docs/ios-device-checklist.md](docs/ios-device-checklist.md) for the manual device checks. CI builds and tests the iOS app in the simulator.

## Capabilities

| Area | Support |
| --- | --- |
| Voice | 48 kHz Opus capture, stereo playback, push-to-talk, voice activation, continuous transmission, mute/deafen, priority speakers, per-user volume, and whispers. |
| Voice quality | Configurable 6–128 kbit/s encoder target, 10/20/40/60 ms packets, server bandwidth budgeting, optional Opus FEC, sequence-aware reordering, loss concealment, and adaptive receive buffering. |
| Channels | Hierarchical navigation, filtering with pinned and hidden channels, listening without joining, channel links, creation/removal, names, hierarchy, ordering, user limits, descriptions, and ACL/group editing subject to server permissions. |
| Messaging | Channel/private messages, formatted descriptions and comments, inline images, per-user text ignore, TTS, notifications, replies from a notification, bounded in-memory history, optional saved history (off by default), and unread indicators. |
| Audio hardware | App-scoped device routing by stable device UID, offline microphone preview, an output test tone, local/server loopback, VoiceProcessingIO echo cancellation, speech-driven system ducking, and Bluetooth input protection. |
| Positioning | Native Mumble Link, stereo virtual seating, manual world coordinates, distance/volume controls, native positional-plugin loading, and source diagnostics. |
| Recording | Synchronized 48 kHz WAV or FLAC: one stereo file (microphone on the left only while transmitting, received mix on the right) or one file per speaker. Each server window owns its recording. |
| Connections | Bookmarks, public directory, DNS SRV, IPv4/IPv6 endpoints, `mumble://` links, automatic TCP fallback, forced TCP mode, voice priority (QoS), reconnect backoff, and an immediate reconnect when the Mac changes networks or wakes. |
| Identities | Client certificate generation and PKCS#12 import/export, certificate-based friends/local nicknames, system TLS trust, and explicit private-server fingerprint approval. |
| macOS | Liquid Glass interface, menu bar controls, trackpad haptics, speaker overlay, a minimal window with only channels and voice controls, global keyboard/mouse shortcuts, named whisper presets, a developer console, and local command-line control. |
| Mac extras | [See below](#made-for-the-mac): one-click updates, muting with AirPods, live captions, Shortcuts and Siri, Focus, Control Center and a widget, controller buttons, sync through iCloud Drive. |
| Languages | English, German, French, Spanish, Polish and Ukrainian, following the language of your Mac. The translations are machine-made; [corrections](#translations) are welcome. |
| Plugins | Stock Mumble plugins (legacy positional, plugin API 1.0/1.2, `.mumble_plugin` bundles) with Mumble 1.5-compatible behavior, plus the optional Swimble Extension ABI for native settings pages, windows, menus, HUD items, chat commands, audio sources, and video surfaces. See the [plugin author guide](PLUGINS.md). |

New installations have no default server. Startup connection is opt-in and uses the last successfully connected saved server. Existing bookmarks are preserved. Empty channels do not display a zero participant count.

## Made for the Mac

| Feature | Where | Good to know |
| --- | --- | --- |
| Mute with the stem of your AirPods | Turn off **Audio Input ▸ Keep Bluetooth headphones in high quality** | Works while the AirPods are the microphone |
| Microphone modes | **Audio Input**, with echo cancellation on | Voice Isolation and Wide Spectrum come from macOS |
| Controller push-to-talk | **Shortcuts**: press the button instead of a key | Any controller macOS supports |
| Live captions | **Audio Output**, or the menu with your own actions | On your Mac only, nothing is kept. Needs Apple silicon; macOS has no Polish or Ukrainian captions |
| Shortcuts and Siri | The Shortcuts app | Mute, deafen, connect, disconnect, join, send, who is here |
| Focus | System Settings ▸ Focus ▸ a Focus ▸ Focus Filters | You stay muted when the Focus ends |
| Control Center and widget | Edit Control Center or the desktop widgets | Mute and deafen; the widget shows your channel. Published builds only |
| Saved chat history | **Messages** | Off by default, not encrypted, without pictures |
| Sync between Macs | **User Interface** | Servers, friends and nicknames, in a file in iCloud Drive. Never passwords or certificates |
| Open at login, Dock menu | **User Interface**; right-click the Dock icon | |

## Security and identity

TLS verifies the requested hostname through the macOS trust store and validates handshake signatures. Private/self-signed certificates require explicit SHA-256 fingerprint approval. Approvals are scoped to the requested host and port; a changed certificate stops connection for review. Server Information can remove a saved approval.

Client private keys and saved passwords live in Keychain. Earlier JSON credential caches and password-bearing bookmarks are migrated only after successful Keychain writes. New bookmark serialization excludes passwords. Identity loading runs away from the main actor; Keychain failures do not silently generate a replacement identity.

UDP voice uses Mumble-compatible OCB2-AES128, including the upstream XEX* countermeasures and replay protection. Incoming control frames have a size limit and read deadlines. Malformed or out-of-range Mumble URL ports are rejected.

Murmur remains authoritative for permissions. Persistent user grants use registered user IDs associated with certificates, rather than temporary session IDs. Older Murmur 1.5 builds can send a stale suppression flag after restoring Speak; affected users may need to reconnect.

## Audio configuration

**Audio Input** contains transmission thresholds, hold times, encoder quality, packet duration, FEC, microphone gain, and device selection. **Audio Output** contains playback volume, receive buffering, positioning, ducking, and microphone tests. Selected devices affect Swimble's audio units, not the Mac's system defaults.

Capture/playback callbacks exchange PCM through bounded lock-free queues. Resampling, Opus, mixing, and recording run on a worker. Statistics calculate FFT data only while displayed. Counters distinguish capture overruns and playback underruns; unavailable signal measurements are identified explicitly rather than estimated as measured values.

Microphone recording follows the transmission gate, including configured hold times. Local monitoring stays out of the received-audio recording track.

Local loopback works without a server. Server loopback requires a connection, uses the standard Mumble loopback voice target, and follows the transmission gate. Use headphones for microphone tests.

Ducking uses Apple's speech-driven voice processing. With ducking disabled, VoiceProcessingIO can still apply Apple's minimum attenuation. Disabling echo cancellation as well selects unprocessed capture. Bluetooth protection selects the built-in microphone for Swimble when appropriate, preserving stereo headphone output.

## Positional audio and game plugins

Native Link reads the POSIX `/MumbleLink.<uid>` layout, including avatar position, camera orientation, context, and player identity. Matching game contexts receive stereo positioning based on direction and distance. Manual positioning uses the original Mumble manual-placement context prefix. Virtual seating provides stereo separation without game integration.

Audio Output exposes near/far distance, far-distance volume, near-field spread, manual coordinates/heading/context, and source diagnostics. This is stereo positional rendering, without head tracking or HRTF processing.

The plugin host loads trusted native legacy positional plugins and modern Mumble plugins (API 1.0/1.2, including positional data); see [Plugins](#plugins). Windows/Wine binaries, Intel-only plugins in native Apple Silicon Swimble, and games that macOS does not permit a plugin to inspect are unsupported.

## Plugins

Swimble loads stock Mumble plugins: legacy positional plugins, the modern plugin API 1.0/1.2, and `.mumble_plugin` bundles or plain libraries. It presents itself to them as Mumble 1.5.0 with API 1.2.0.

- **Installing:** use **Plugins ▸ Install Plugin…**, the Plugins settings tab, or drag a bundle onto a server window. Plugins in Mumble's own plugin folders are listed as "Found in Mumble".
- **Trust:** each plugin must be trusted for its exact SHA-256 before it runs. Enabled plugins load at launch; hold Option while launching to skip them.
- **Swimble Extension ABI:** plugins can optionally use it to add native settings pages, windows, menus, HUD items, chat commands and filters, audio sources, and video surfaces. The same binary keeps working in stock Mumble.
- **Security:** plugins run in-process with Swimble's full privileges. Permission grants are a courtesy, not a sandbox.

The [plugin author guide](PLUGINS.md) covers the compatibility notes, the extension ABI, and the Rust SDK.

## Shortcuts and local control

Global shortcuts target the last focused Swimble server window. Closing that window releases held transmission state and selects another connected session. Keyboard, side-mouse and game controller bindings support PTT, mute/deafen, overlay visibility, push-to-mute, transmission latching, transmission mode, volume, sending a text or the copied text, joining, listening to and linking channels, opening windows, and named whisper presets. Channel actions and whisper presets are scoped to their server.

The app bundles a local CLI:

```sh
/Applications/Swimble.app/Contents/MacOS/swimble-rpc mute
/Applications/Swimble.app/Contents/MacOS/swimble-rpc toggledeaf
/Applications/Swimble.app/Contents/MacOS/swimble-rpc starttalking
/Applications/Swimble.app/Contents/MacOS/swimble-rpc stoptalking
/Applications/Swimble.app/Contents/MacOS/swimble-rpc join 12
```

Run `swimble-rpc --help` for the command vocabulary. The control socket is restricted to the current macOS user. A `queued` response acknowledges dispatch to the active session, not server acceptance of a permission-controlled operation.

## Compatibility

The protocol targets standard Mumble 1.5 and 1.6 Murmur servers, including 1.5+ protobuf voice packets and legacy voice fallback. Default control/voice port: TCP/TLS and UDP `64738`. Tests run against Murmur 1.5.939 and 1.6.1001 and against the original Mumble client 1.5.735.

Public server browsing uses Mumist.eu with a Mumble.info fallback; activity data depends on the source.

### Differences from the original client

Left out on purpose:

| Not in Swimble | Instead |
| --- | --- |
| Overlay injected into games | A floating overlay window; macOS doesn't let apps draw inside others |
| CELT and Speex | Opus only, which every supported server uses |
| Ogg and MP3 recordings | WAV and FLAC |
| Windows and Wine plugins | Native Mac plugins |
| Screen sharing, webcams, server extensions | Not part of Mumble |

## Contributing

Bug reports, translations, tests on real devices and code are all welcome. [CONTRIBUTING.md](CONTRIBUTING.md) explains where to start, how to build and test, and how to open a pull request.

**59 of 63 tasks** from the [Mumble/Murmur compatibility audit](TO-DO.md) are done. The open ones need [hardware, a person or a release](CONTRIBUTING.md#where-to-start), not code.

### Build and test

With Xcode 26 or later and [Rust](https://rustup.rs) installed:

```sh
brew install protobuf xcodegen cmake
./scripts/build_opus.sh
./scripts/build_bridge.sh
xcodebuild -project MacClient/Swimble.xcodeproj -scheme Swimble -destination 'platform=macOS' build
```

`./scripts/check_environment.sh` says what is missing on your Mac. The [tests](CONTRIBUTING.md#test) run against real Mumble servers in Docker. `./scripts/build_release.sh` builds the installer; see the [release instructions](scripts/RELEASING.md).

### Translations

The translations are machine-made. [Correct a text or add a language](CONTRIBUTING.md#translations) in Xcode, or [report a wrong text](https://github.com/jurek-zsl/Swimble/issues/new?template=translation.yml).

## Architecture

| Component | Responsibility |
| --- | --- |
| `rust-core/` | Mumble networking and state, TLS/OCB2, Protobuf voice/control, Opus, resampling, buffering/mixing, positional sources, recording, and local control transport. |
| `MacClient/` | SwiftUI, CoreAudio/AVAudioEngine hardware I/O, Keychain integration, global shortcuts, notifications, and application preferences. |
| UniFFI | Commands, events, state snapshots, and generated Swift bindings. |
| Native PCM boundary | Bounded `rtrb` queues accessed through a small C ABI, avoiding array serialization on audio callbacks. |

Edit `MacClient/project.yml` and regenerate with XcodeGen; do not edit `.pbxproj` directly. Rust FFI changes require regenerating the bridge. Protocol definitions and imported plugin headers retain their upstream Mumble BSD license.

## License

Swimble is licensed under the [MIT License](LICENSE). Third-party components retain their respective licenses.
