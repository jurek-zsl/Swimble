#!/bin/bash
# Xcode build phase: puts the Opus library the app was linked against inside the
# app. Without it the app loads Opus from wherever it was built, which fails on
# another Mac and makes macOS ask for access to that folder.
set -euo pipefail

contents="$TARGET_BUILD_DIR/$CONTENTS_FOLDER_PATH"
embedded='@executable_path/../Frameworks/libopus.0.dylib'
found=""

# Signing the app's program below seals the whole app, which needs signed
# extensions. Builds without signing leave them unsigned.
for extension in "$contents/PlugIns"/*.appex; do
  [[ -d "$extension" ]] || continue
  codesign --verify "$extension" 2>/dev/null || codesign --force --sign - "$extension"
done

for binary in "$contents/MacOS/$EXECUTABLE_NAME" "$contents/MacOS/$EXECUTABLE_NAME.debug.dylib"; do
  [[ -f "$binary" ]] || continue
  # One line per architecture; every slice links the same file.
  linked="$(otool -L "$binary" | awk '/libopus/ && !/architecture/ { print $1; exit }')"
  [[ -n "$linked" ]] || continue
  found=1
  [[ "$linked" == "$embedded" ]] && continue

  # Prefer the library of this checkout: a copied build folder still carries the
  # path of the checkout it was built in.
  source="$SRCROOT/../build/opus-macos26/lib/libopus.0.dylib"
  [[ -f "$source" ]] || source="$linked"
  if [[ ! -f "$source" ]]; then
    echo "error: Opus is missing: $source. Run scripts/build_opus.sh first." >&2
    exit 1
  fi

  # Homebrew builds for the macOS it runs on. Such a library may not load on older ones.
  newest="$(otool -l "$source" | awk '$1 == "minos" { print $2 }' | sort -V | tail -1)"
  if [[ "$(printf '%s\n%s\n' "$newest" "$MACOSX_DEPLOYMENT_TARGET" | sort -V | tail -1)" != "$MACOSX_DEPLOYMENT_TARGET" ]]; then
    problem="$source needs macOS $newest, but Swimble supports macOS $MACOSX_DEPLOYMENT_TARGET. Run scripts/build_opus.sh."
    if [[ "$CONFIGURATION" == Release ]]; then echo "error: $problem" >&2; exit 1; fi
    echo "warning: $problem"
  fi

  library="$contents/Frameworks/libopus.0.dylib"
  mkdir -p "$contents/Frameworks" "$contents/Resources/Licenses"
  cp -fL "$source" "$library"
  chmod 755 "$library"
  install_name_tool -id '@rpath/libopus.0.dylib' "$library" 2>/dev/null
  codesign --force --sign "${EXPANDED_CODE_SIGN_IDENTITY:--}" "$library"
  install_name_tool -change "$linked" "$embedded" "$binary" 2>/dev/null
  # Xcode signs the app itself after this phase, but not always its debug library.
  codesign --force --sign "${EXPANDED_CODE_SIGN_IDENTITY:--}" "$binary"

  for notice in "$(dirname "$source")/../COPYING" "$(dirname "$source")/../share/doc/opus/COPYING"; do
    if [[ -f "$notice" ]]; then cp -f "$notice" "$contents/Resources/Licenses/Opus-COPYING.txt"; break; fi
  done
done

if [[ -z "$found" ]]; then
  echo "error: The app doesn't link Opus." >&2
  exit 1
fi
