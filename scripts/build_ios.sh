#!/bin/bash
# Archives the iOS/iPadOS app and exports a signed IPA, uploads to TestFlight, or
# packages an unsigned IPA for sideloaders (SideStore, LiveContainer, AltStore).
# Usage: SWIMBLE_TEAM_ID=ABCDE12345 ./scripts/build_ios.sh [adhoc|testflight]
#        ./scripts/build_ios.sh unsigned   (no team ID needed)
# Optional: SWIMBLE_IOS_BUILD=<n> overrides CFBundleVersion from project.yml.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "$REPO_ROOT"

MODE="${1:-adhoc}"
case "$MODE" in
  adhoc|testflight|unsigned) ;;
  *) echo "Usage: SWIMBLE_TEAM_ID=<team id> $0 [adhoc|testflight|unsigned]" >&2; exit 2 ;;
esac

if [[ "$MODE" != "unsigned" && -z "${SWIMBLE_TEAM_ID:-}" ]]; then
  echo "error: SWIMBLE_TEAM_ID is not set. Set it to your 10-character Apple Developer team ID." >&2
  exit 1
fi
if [[ "$MODE" != "unsigned" && ! "$SWIMBLE_TEAM_ID" =~ ^[A-Z0-9]{10}$ ]]; then
  echo "error: SWIMBLE_TEAM_ID must be 10 uppercase letters/digits (got '${SWIMBLE_TEAM_ID}')." >&2
  exit 1
fi

# Default build number: the current iOS CFBundleVersion in project.yml.
if [[ -z "${SWIMBLE_IOS_BUILD:-}" ]]; then
  SWIMBLE_IOS_BUILD="$(awk '/^  SwimbleMobile:/{m=1} m && /CFBundleVersion:/{gsub(/[" ]/,"",$2); print $2; exit}' MacClient/project.yml)"
fi
if [[ ! "$SWIMBLE_IOS_BUILD" =~ ^[0-9]+$ ]]; then
  echo "error: could not determine a numeric iOS build number (got '${SWIMBLE_IOS_BUILD}')." >&2
  exit 1
fi

./scripts/check_versions.py
./scripts/build_bridge_ios.sh

ARCHIVE="build/ios/Swimble.xcarchive"
EXPORT_PATH="build/ios/${MODE}"
rm -rf "$ARCHIVE" "$EXPORT_PATH"

VERSION="$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' MacClient/iOS/Info.plist)"

if [[ "$MODE" == "unsigned" ]]; then
  echo "==> Archiving SwimbleMobile ${VERSION} (build ${SWIMBLE_IOS_BUILD}), unsigned..."
  xcodebuild archive \
    -project MacClient/Swimble.xcodeproj -scheme SwimbleMobile \
    -destination 'generic/platform=iOS' \
    -archivePath "$ARCHIVE" \
    CODE_SIGNING_ALLOWED=NO \
    CURRENT_PROJECT_VERSION="$SWIMBLE_IOS_BUILD"
  mkdir -p "$EXPORT_PATH/Payload"
  cp -R "$ARCHIVE/Products/Applications/Swimble.app" "$EXPORT_PATH/Payload/"
  IPA="$EXPORT_PATH/Swimble-${VERSION}-ios-unsigned.ipa"
  (cd "$EXPORT_PATH" && zip -qry "$(basename "$IPA")" Payload)
  rm -rf "$EXPORT_PATH/Payload"
  echo "==> Unsigned IPA: ${IPA} (re-signed by the sideloader; not installable as is)"
  exit 0
fi

echo "==> Archiving SwimbleMobile (build ${SWIMBLE_IOS_BUILD})..."
xcodebuild archive \
  -project MacClient/Swimble.xcodeproj -scheme SwimbleMobile \
  -destination 'generic/platform=iOS' \
  -archivePath "$ARCHIVE" \
  DEVELOPMENT_TEAM="$SWIMBLE_TEAM_ID" \
  CURRENT_PROJECT_VERSION="$SWIMBLE_IOS_BUILD" \
  -allowProvisioningUpdates

# The committed plists carry no team ID; add it to a temporary copy.
OPTIONS="$(mktemp -t swimble-export).plist"
trap 'rm -f "$OPTIONS"' EXIT
cp "scripts/ExportOptions-${MODE}.plist" "$OPTIONS"
/usr/libexec/PlistBuddy -c "Add :teamID string ${SWIMBLE_TEAM_ID}" "$OPTIONS"

echo "==> Exporting (${MODE})..."
xcodebuild -exportArchive \
  -archivePath "$ARCHIVE" \
  -exportOptionsPlist "$OPTIONS" \
  -exportPath "$EXPORT_PATH" \
  -allowProvisioningUpdates

if [[ "$MODE" == "testflight" ]]; then
  echo "==> Uploaded to App Store Connect. Wait for processing, then add testers."
else
  echo "==> IPA: ${EXPORT_PATH}/Swimble.ipa"
fi
