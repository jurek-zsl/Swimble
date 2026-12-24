# macOS releases

Set `CFBundleShortVersionString` and `CFBundleVersion` in `MacClient/project.yml`,
then run from the repository root:

```sh
./scripts/build_release.sh
```

This rebuilds the Rust bridge with `MACOSX_DEPLOYMENT_TARGET=26.0`, regenerates
the Xcode project, builds a checksum-verified Opus 1.6.1 for macOS 26, and
builds the Release app. Xcode leaves this intermediate app unsigned; the
packager signs it after embedding Opus. It creates
`build/Swimble-<version>.dmg` and its `.dmg.sha256` checksum. Release builds are
universal (`arm64` + `x86_64`), so one DMG runs on Apple Silicon and Intel Macs,
and are ad hoc signed, without Apple notarization.

The packager refuses to produce a DMG unless the app executable, the widgets, the
bundled `swimble-rpc` CLI, and the embedded Opus dylib all contain both architectures.

The script also writes the version and checksum into `Casks/swimble.rb`. Commit
that once the release is published; until then `brew install` would find no file.

The packaging script copies the app into a fresh temporary staging directory outside the
workspace, embeds
Opus and its license, rewrites the library load path, and signs the resulting
bundle. It checks that no Homebrew or user-directory dependencies remain.

The installer uses `assets/swimble-dmg/Swimble-DMG-Background.tiff` and the
positions in `assets/swimble-dmg/Finder-layout.json`. Its `.DS_Store` is written
on the mounted writable image, so the background alias refers to a file inside
the volume. After compression, the script remounts the final read-only image
and verifies the background alias, icon size and positions, Applications link,
bundled Opus library, and application signature. Finder automation is not needed
to generate the layout.

To package an already-built Release app:

```sh
build/packaging-tools/venv/bin/python scripts/package_dmg.py \
  --app build/release-derived-data/Build/Products/Release/Swimble.app \
  --output build/Swimble-<version>.dmg
```

The packager refuses to replace an existing output file. After inspecting the
mounted installer in Finder, publish the version tag and release with the DMG
and checksum as release assets. Keep unrelated working-tree edits out of the
release commit.

## Developer ID and notarization

Install a **Developer ID Application** certificate with its private key in the
build Mac's Keychain. An Apple developer account login by itself does not install
this identity. Save notarization credentials with `xcrun notarytool
store-credentials`, then build with the identity and profile names:

```sh
export SWIMBLE_SIGNING_IDENTITY='Developer ID Application: Your Name (TEAMID)'
export SWIMBLE_NOTARY_PROFILE='Swimble'
./scripts/build_release.sh
```

The packager signs embedded code with hardened runtime, submits/staples the app,
then signs and notarizes/staples the final DMG. Credentials remain in Keychain;
never commit certificates, private keys, passwords, or API keys. A failed signing
or notarization step fails the build rather than falling back to ad hoc signing.
Without these variables, the output remains explicitly ad hoc signed.

The app entitlement permits loading user-selected native plugins signed by
other developers. Swimble hosts the Mumble plugin API and its own extension API
(see PLUGINS.md). Review this policy when changing plugin support.

The widgets (`SwimbleWidgets.appex`) are sandboxed and talk to the app through an
app group named after the developer's team. The packager reads the team from the
signature and adds the group; macOS needs no provisioning profile for such a
name. Ad hoc builds have no team, so their widgets always say "Not connected".

Swimble updates itself from the DMG of the latest GitHub release. Its name must
stay `Swimble-<version>.dmg`, and the app must be notarized and signed by the
same team as before, or installed copies refuse it.

## Release verification

CI must be green on the commit. It covers versions, notices, lints, Murmur 1.5
and 1.6, the original Mumble client, both architectures and the iOS app. Locally:

```sh
./scripts/check_environment.sh
./scripts/check_versions.py
./scripts/third_party.py --check
./scripts/test_acl.sh 1.5 && ./scripts/test_acl.sh 1.6
./scripts/test_original_mumble.sh 1.5 && ./scripts/test_original_mumble.sh 1.6
```

Microphone hardware tests skip when the test application has not already been
authorized. Record this separately from synthetic/live-server audio validation.
The installer verifies its persisted background alias and positions after
remounting the compressed image. The bundled CLI is
`Swimble.app/Contents/MacOS/swimble-rpc`.

Push the tested commit first. Create a new immutable version tag and publish the
DMG and `.dmg.sha256` together; do not replace an existing release's assets.

## Release gate

On a Mac that never had Swimble or developer tools, Intel and Apple Silicon:

1. `shasum -a 256 -c Swimble-<version>.dmg.sha256` succeeds.
2. The DMG opens with its background and icons in place; the copied app opens
   without a warning. `spctl -a -vv /Applications/Swimble.app` says "Notarized
   Developer ID"; `xcrun stapler validate` succeeds on the app and the DMG.
3. The microphone prompt appears on the first connection and voice works.
4. A global shortcut works after allowing Accessibility.
5. A plugin loads after it was trusted.
6. `swimble-rpc mute` mutes the running app.
7. The Control Center button and the widget mute the running app.
8. The previous version offers this one, installs it and opens again.

# iOS and iPadOS releases

The iOS app (`SwimbleMobile`) is distributed as an ad hoc IPA or through
TestFlight. CI builds and tests it; App Store submission is not set up.

Requirements: an Apple Developer Program membership, your 10-character team ID,
and an Xcode that is signed in to that account (the export uses automatic
signing with `-allowProvisioningUpdates`). For TestFlight you also need an App
Store Connect app record for `com.swimble.Swimble.mobile`. For ad hoc IPAs the
test devices must be registered in your developer account.

1. Set the marketing version as for macOS: `CFBundleShortVersionString` in both
   targets of `MacClient/project.yml` must equal the Rust crate version
   (`./scripts/check_versions.py` enforces this and fails naming `SwimbleMobile`
   on a mismatch).
2. Raise the iOS `CFBundleVersion` under `SwimbleMobile` in `project.yml`. It is
   independent of the Mac build number and must increase for every TestFlight
   upload. `SWIMBLE_IOS_BUILD=<n>` overrides it for one run.
3. Run from the repository root:

```sh
SWIMBLE_TEAM_ID=ABCDE12345 ./scripts/build_ios.sh testflight   # uploads to App Store Connect
SWIMBLE_TEAM_ID=ABCDE12345 ./scripts/build_ios.sh adhoc        # build/ios/adhoc/Swimble.ipa
```

The script checks versions, rebuilds the Rust libraries for iOS
(`build_bridge_ios.sh`), archives to `build/ios/Swimble.xcarchive`, and exports
with `scripts/ExportOptions-<mode>.plist` (`release-testing`, or
`app-store-connect` with `destination: upload`). The committed plists contain no
team ID; the script adds it to a temporary copy. It fails with a clear message
if `SWIMBLE_TEAM_ID` is unset or malformed.

4. TestFlight: wait for App Store Connect to finish processing the build, answer
   any export-compliance question, then add testers. Run through
   [docs/ios-device-checklist.md](../docs/ios-device-checklist.md) on a real
   iPhone and iPad.

Never commit team IDs, certificates, provisioning profiles, or API keys.
Without a team ID, `./scripts/build_ios.sh unsigned` writes
`build/ios/unsigned/Swimble-<version>-ios-unsigned.ipa`, an unsigned IPA for
sideloaders such as SideStore and LiveContainer, which re-sign it with the
user's own Apple ID. It cannot be installed directly. Attach it to the GitHub
release as the iOS beta. You can also check that the project archives for devices:
`xcodebuild archive -scheme SwimbleMobile -destination 'generic/platform=iOS'
-archivePath build/ios/Swimble.xcarchive CODE_SIGNING_ALLOWED=NO` (after
`./scripts/build_bridge_ios.sh`). That produces an unsigned archive only.

