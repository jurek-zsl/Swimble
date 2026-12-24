#!/bin/bash
# Builds libmumble_core.a for iOS device and simulator (arm64).
# Does not touch the Mac artifacts or regenerate the (shared) uniffi bindings.
set -euo pipefail
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-26.0}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

if command -v rustup >/dev/null 2>&1; then
  rustup target add aarch64-apple-ios aarch64-apple-ios-sim
fi

cd "${REPO_ROOT}/rust-core"
build_target() {
  local triple="$1" out_dir="$2"
  echo "==> Building rust-core for ${triple}..."
  cargo build --release --lib --target "${triple}"
  mkdir -p "${REPO_ROOT}/MacClient/Generated/${out_dir}"
  cp "target/${triple}/release/libmumble_core.a" "${REPO_ROOT}/MacClient/Generated/${out_dir}/"
}
build_target aarch64-apple-ios ios
build_target aarch64-apple-ios-sim iossim
"${SCRIPT_DIR}/check_bindings.py" "${REPO_ROOT}"/MacClient/Generated/{ios,iossim}/libmumble_core.a

echo "==> Generating Xcode project with xcodegen..."
cd "${REPO_ROOT}/MacClient"
xcodegen generate

echo "==> iOS bridge build complete."
