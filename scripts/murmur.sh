#!/bin/bash
# Disposable Murmur servers for the live tests, one per supported release.
#
#   scripts/murmur.sh start [1.5|1.6] [port]    default: 1.5 on 64738
#   scripts/murmur.sh stop  [1.5|1.6] [port]
#   scripts/murmur.sh logs  [1.5|1.6] [port]
#
# Extra settings go in MURMUR_ENV, e.g. MURMUR_ENV="MUMBLE_CONFIG_ALLOWRECORDING=false".
# Tests use the server on $SWIMBLE_MURMUR_PORT (default 64738).
set -euo pipefail

# Pinned, so that a result can be repeated. To update: take the digest of a
# release from https://hub.docker.com/r/mumblevoip/mumble-server/tags.
image_for() {
  case "$1" in
    1.5) echo "mumblevoip/mumble-server:v1.5.939-1@sha256:57ba5de7c25697ecec9b8adce72e0bce90e27b0bac1e9702a6aec15266f26101" ;;
    1.6) echo "mumblevoip/mumble-server:v1.6.1001-0@sha256:5955fdc77ef9f34d078a21f4d109be36da2e52a986da750c731b86b724c76c32" ;;
    *) echo "Unknown Murmur release '$1': use 1.5 or 1.6" >&2; exit 2 ;;
  esac
}

command="${1:-}" release="${2:-1.5}" port="${3:-64738}"
image="$(image_for "$release")"
name="swimble-murmur-${release}-${port}"

docker info >/dev/null 2>&1 || { echo "Docker is not running. Start Docker Desktop or OrbStack first." >&2; exit 1; }

case "$command" in
  start)
    if [[ -n "$(docker ps --quiet --filter "name=^${name}$")" ]]; then echo "${name} is already running"; exit 0; fi
    settings=()
    for setting in ${MURMUR_ENV:-}; do settings+=(--env "$setting"); done
    # Every test connects from the same address; Murmur's default autoban (10
    # connections in 120 s, successful ones included) would ban the machine.
    docker run --rm --detach --name "$name" --env MUMBLE_CONFIG_AUTOBANATTEMPTS=0 ${settings[@]+"${settings[@]}"} \
      --publish "127.0.0.1:${port}:64738/tcp" --publish "127.0.0.1:${port}:64738/udp" \
      --publish "[::1]:${port}:64738/tcp" --publish "[::1]:${port}:64738/udp" "$image" >/dev/null
    for _ in {1..100}; do
      if docker logs "$name" 2>&1 | grep -q 'Not registering server as public'; then echo "Murmur ${release} is ready on 127.0.0.1:${port}"; exit 0; fi
      sleep 0.2
    done
    docker logs --tail 30 "$name" >&2
    docker stop "$name" >/dev/null
    echo "Murmur ${release} did not become ready" >&2
    exit 1 ;;
  stop)
    docker stop "$name" >/dev/null
    # Docker removes it a moment later; until then its name can't be used again.
    for _ in {1..50}; do docker container inspect "$name" >/dev/null 2>&1 || break; sleep 0.1; done
    echo "Stopped ${name}" ;;
  logs) docker logs "$name" ;;
  *) sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2 ;;
esac
