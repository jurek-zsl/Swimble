#!/bin/bash
# Says what is missing to build Swimble (nothing else), test it (--test) or release it (--release).
set -uo pipefail
cd "$(dirname "$0")/.."
problems=0
good() { printf '  ok       %s\n' "$1"; }
bad() { printf '  missing  %s\n           %s\n' "$1" "$2"; problems=$((problems + 1)); }
have() { if command -v "$1" >/dev/null 2>&1; then good "$1"; else bad "$1" "$2"; fi; }

if version="$(xcodebuild -version 2>/dev/null)"; then
    good "$(echo "$version" | head -1)"
    sdk="$(xcrun --sdk macosx --show-sdk-version 2>/dev/null || echo 0)"
    if [ "${sdk%%.*}" -ge 26 ]; then good "macOS $sdk SDK"; else bad "macOS 26 SDK" "Install Xcode 26 or newer; this one has SDK $sdk."; fi
else
    app="$(ls -d /Applications/Xcode*.app 2>/dev/null | head -1)"
    if [ -n "$app" ]; then
        bad "Xcode" "Only the command line tools are selected. Run: export DEVELOPER_DIR=$app/Contents/Developer"
    else
        bad "Xcode" "Install Xcode 26 or newer from the App Store."
    fi
fi
have cargo "Install Rust: https://rustup.rs"
have protoc "brew install protobuf"
have xcodegen "brew install xcodegen"
have cmake "brew install cmake"
have python3 "Install the Xcode command line tools: xcode-select --install"
targets="$(rustup target list --installed 2>/dev/null)"
for target in aarch64-apple-darwin x86_64-apple-darwin; do
    if echo "$targets" | grep -qx "$target"; then good "Rust target $target"; else bad "Rust target $target" "rustup target add $target"; fi
done

opus=build/opus-macos26/lib/libopus.0.dylib
if [ -f "$opus" ]; then
    good "Opus for macOS 26 ($(lipo -archs "$opus"))"
elif [ "${1:-}" != --release ]; then
    bad "Opus for macOS 26" "./scripts/build_opus.sh"
fi

if [ "${1:-}" = --test ]; then
    if docker info >/dev/null 2>&1; then good "Docker"; else bad "Docker" "Start Docker Desktop or OrbStack; the test servers run in it."; fi
    port="${SWIMBLE_MURMUR_PORT:-64738}"
    if nc -z -w 2 127.0.0.1 "$port" 2>/dev/null; then good "Murmur on port $port"; else bad "Murmur on port $port" "./scripts/murmur.sh start"; fi
fi
if [ "${1:-}" = --release ] && [ -n "${SWIMBLE_SIGNING_IDENTITY:-}" ]; then
    if security find-identity -v -p codesigning | grep -qF "$SWIMBLE_SIGNING_IDENTITY"; then good "Signing identity"; else bad "Signing identity" "Install the Developer ID certificate named in SWIMBLE_SIGNING_IDENTITY."; fi
fi
free=$(df -g . | awk 'NR == 2 { print $4 }')
[ "$free" -ge 5 ] || echo "  note     Only $free GB is free. A complete universal build may not fit."

[ "$problems" -eq 0 ] || { echo "$problems to fix."; exit 1; }
echo "Ready."
