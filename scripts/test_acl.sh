#!/bin/bash
# Tests that need an administrator or special settings, each on a disposable
# Murmur (port 64739); never change the developer's server.
#   scripts/test_acl.sh [1.5|1.6]
set -euo pipefail
cd "$(dirname "$0")/.."
release="${1:-1.5}"
trap 'status=$?; [[ $status == 0 ]] || scripts/murmur.sh logs "$release" 64739 2>&1 | tail -30; scripts/murmur.sh stop "$release" 64739 >/dev/null 2>&1 || true' EXIT

run() { cargo test --manifest-path rust-core/Cargo.toml --locked --test murmur_integration "$1" -- --ignored --nocapture; }

# The credential is only for this disposable localhost-bound test container.
MURMUR_ENV="MUMBLE_SUPERUSER_PASSWORD=swimble-local-acl-fixture" scripts/murmur.sh start "$release" 64739
run test_acl_admin_fixture
run channel_descriptions_are_fetched_on_demand
scripts/murmur.sh stop "$release" 64739

MURMUR_ENV="MUMBLE_CONFIG_ALLOWRECORDING=false" scripts/murmur.sh start "$release" 64739
run live_server_forbidding_recording_is_honoured
