# Contributing to Swimble

Thank you for helping. You don't have to write code: bug reports, corrected translations and tests on real devices are just as useful.

- **Something is broken or missing?** [Open an issue](https://github.com/jurek-zsl/Swimble/issues/new/choose).
- **Found a security problem?** Report it [privately](SECURITY.md).
- **Want to change something?** Read on. For anything bigger than a small fix, open an issue first, so that nobody works for nothing.

## Where to start

- [Open issues](https://github.com/jurek-zsl/Swimble/issues), especially those marked [good first issue](https://github.com/jurek-zsl/Swimble/labels/good%20first%20issue) or [help wanted](https://github.com/jurek-zsl/Swimble/labels/help%20wanted).
- [Translations](#translations), which are machine-made.
- [TO-DO.md](TO-DO.md), the backlog from comparing Swimble with the original Mumble client. The tasks still open need hardware, a person or a release rather than code:

| Open task | What it takes |
| --- | --- |
| [TEST-06](TO-DO.md#test-06) | USB and Bluetooth headsets, sleep/wake, listening for echo |
| [UX-09](TO-DO.md#ux-09) | Using the app with VoiceOver |
| [REL-01](TO-DO.md#rel-01) | A clean Intel Mac and a clean Apple Silicon Mac with macOS 26 |
| [REL-02](TO-DO.md#rel-02) | A signed release checked on a clean Mac |

In the backlog, P1 covers privacy, identity, audio correctness and connection reliability; P2 compatibility, usability and release quality; P3 optional parity.

Screen sharing, webcams and server extensions are out of scope: Swimble works with standard Mumble servers.

## Build

You need a Mac with Xcode 26 or later and [Rust](https://rustup.rs).

```sh
brew install protobuf xcodegen cmake
./scripts/build_opus.sh
./scripts/build_bridge.sh
./scripts/check_environment.sh    # says what is still missing
xcodebuild -project MacClient/Swimble.xcodeproj -scheme Swimble -destination 'platform=macOS' build
```

After that you can also work in Xcode: open `MacClient/Swimble.xcodeproj`. To rebuild the Rust part faster, build only for your own Mac: `SWIMBLE_ARCHS="$(uname -m)" ./scripts/build_bridge.sh`.

For the iPhone and iPad app, run `./scripts/build_bridge_ios.sh` and build the scheme `SwimbleMobile`.

## Find your way around

| Folder | What is in it |
| --- | --- |
| `rust-core/src/` | Everything about Mumble: network, encryption, voice, mixing, recording, plugins |
| `rust-core/tests/` | Tests against a real server |
| `rust-core/sdk/` | The Rust SDK for [plugins](PLUGINS.md) |
| `MacClient/Sources/` | The Mac app |
| `MacClient/iOS/` | The iPhone and iPad app |
| `MacClient/Shared/` | Code and texts that both apps use |
| `MacClient/Widgets/` | The widget and Control Center buttons |
| `MacClient/Tests/`, `MacClient/iOSTests/` | Swift tests |
| `MacClient/Generated/` | Made by `build_bridge.sh`; don't edit |
| `scripts/` | Building, testing and [releasing](scripts/RELEASING.md) |

## Rules that keep the code together

- Mumble networking and audio processing belong in Rust. Windows, Keychain, input and audio hardware belong in Swift. [AGENTS.md](AGENTS.md) has the details.
- Never edit `project.pbxproj`. Change `MacClient/project.yml`; `build_bridge.sh` generates the project from it.
- After changing what Rust offers to Swift, run `./scripts/build_bridge.sh` and commit the generated files.
- No AppKit or UIKit in `MacClient/Shared/`.
- Never commit certificates, private keys, passwords or team IDs.

## Test

The server tests need Docker (Docker Desktop or OrbStack). `./scripts/check_environment.sh --test` checks that everything is ready.

```sh
./scripts/murmur.sh start 1.5          # a disposable server on port 64738; also 1.6
cargo test --manifest-path rust-core/Cargo.toml --locked -- --test-threads=1
./scripts/test_acl.sh 1.5              # admin tests on their own server, port 64739
./scripts/test_original_mumble.sh 1.5  # the original Mumble client, in a container
xcodebuild -project MacClient/Swimble.xcodeproj -scheme Swimble -destination 'platform=macOS' -parallel-testing-enabled NO test
```

Run what fits your change:

| You changed | Run |
| --- | --- |
| Rust | `cargo fmt`, the lints below and `cargo test` |
| The protocol | Also `test_acl.sh` and `test_original_mumble.sh`: two Swimbles can agree on a mistake |
| Swift | The `xcodebuild` tests |
| `MacClient/Shared/` or Rust exports | Also the iOS app |
| Texts | `./scripts/update_strings.sh` |
| Dependencies | `./scripts/third_party.py` |

```sh
cargo clippy --manifest-path rust-core/Cargo.toml --locked --all-targets -- -D warnings
```

Options for the Swift tests, set before `xcodebuild`:

- `TEST_RUNNER_SWIMBLE_MURMUR_PORT=64738`: two app sessions meet on that server.
- `TEST_RUNNER_SWIMBLE_SCREENSHOTS=<folder>`: save a picture of every window.
- `TEST_RUNNER_SWIMBLE_LONG_TEXT=1`: double every text, as a long translation would.

Microphone tests are skipped unless access was already granted.

## Translations

The texts are in `MacClient/Shared/Localizable.xcstrings` (permission prompts: `InfoPlist.xcstrings`). Open the file in Xcode to correct a text or add a language; a text without a translation appears in English. To see the windows in another language, save pictures with the option above and add `-testLanguage de` to `xcodebuild`.

If you don't use Xcode, describe the correction in a [translation issue](https://github.com/jurek-zsl/Swimble/issues/new?template=translation.yml).

## Open a pull request

1. Fork the repository and create a branch from `main`.
2. Keep to one topic. Two small pull requests are easier to review than one big one.
3. Say what changes for the user, how you tested it, and what you couldn't test. Add screenshots for visible changes.
4. If you finish a task from [TO-DO.md](TO-DO.md), tick it there.

GitHub Actions runs the Linux, macOS and iOS tests, AddressSanitizer and a check for known vulnerabilities. They have to pass before merging.

By contributing you agree that your work is published under the [MIT License](LICENSE).
