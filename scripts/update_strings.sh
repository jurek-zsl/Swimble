#!/bin/bash
# Brings MacClient/Shared/Localizable.xcstrings up to date with the strings in the
# code of the Mac and iOS apps and the widgets. With --check it changes nothing and fails when the
# catalog is behind.
set -euo pipefail
cd "$(dirname "$0")/../MacClient"
catalog=Shared/Localizable.xcstrings
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT

# The compiler knows the types inside "\(…)"; reading the text alone would not.
strings_of() { # name, SDK, target, module, folders…
    local name=$1 sdk=$2 target=$3 module=$4; shift 4
    mkdir -p "$work/$name"
    find "$@" -name '*.swift' -print0 | sort -z | xargs -0 xcrun --sdk "$sdk" swiftc -emit-module -emit-module-path "$work/$name.swiftmodule" -swift-version 6 -parse-as-library \
        -target "$target" -module-name "$module" -import-objc-header Shared/Audio/NativeAudioBridge.h -I Generated \
        -Xcc -fmodule-map-file="$PWD/Generated/mumble_coreFFI.modulemap" -Xcc -I"$PWD/Generated" \
        -emit-localized-strings -emit-localized-strings-path "$work/$name" -suppress-warnings Generated/mumble_core.swift
}
strings_of mac macosx arm64-apple-macosx26.0 Swimble Sources Shared Widgets/CallLink.swift &
mac=$!
strings_of widgets macosx arm64-apple-macosx26.0 SwimbleWidgets Widgets &
widgets=$!
strings_of ios iphonesimulator arm64-apple-ios26.0-simulator SwimbleMobile iOS Shared &
ios=$!
wait "$mac"; wait "$widgets"; wait "$ios"

arguments=()
while IFS= read -r file; do arguments+=(--stringsdata "$file"); done < <(find "$work" -name '*.stringsdata' | sort)
[ ${#arguments[@]} -gt 0 ] || { echo "The compiler found no strings." >&2; exit 1; }
[ -f "$catalog" ] || echo '{"sourceLanguage":"en","strings":{},"version":"1.0"}' > "$catalog"
cp "$catalog" "$work/Localizable.xcstrings"
xcrun xcstringstool sync "$work/Localizable.xcstrings" "${arguments[@]}"

if [ "${1:-}" = --check ]; then
    cmp -s "$catalog" "$work/Localizable.xcstrings" || { echo "$catalog is behind the code; run scripts/update_strings.sh" >&2; exit 1; }
else
    cp "$work/Localizable.xcstrings" "$catalog"
fi
