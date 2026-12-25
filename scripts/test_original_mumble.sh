#!/bin/bash
# Voice, text, whisper, listening and states between Swimble and the original
# Mumble client, which runs in a container with a virtual screen and sound card;
# then a call during which UDP stops working for a while.
#   scripts/test_original_mumble.sh [1.5|1.6]     (the server's release)
#   BAD_NETWORK="loss 8% delay 20ms 15ms" scripts/test_original_mumble.sh
set -euo pipefail
cd "$(dirname "$0")/.."
release="${1:-1.5}" server="swimble-murmur-${1:-1.5}-64739"
trap 'docker rm --force swimble-original >/dev/null 2>&1 || true; scripts/murmur.sh stop "$release" 64739 >/dev/null 2>&1 || true' EXIT

MURMUR_ENV="MUMBLE_SUPERUSER_PASSWORD=swimble-local-acl-fixture" scripts/murmur.sh start "$release" 64739
if [[ "$release" != 1.5 ]]; then
  # --foreground: see test_acl.sh.
  docker exec "$server" mumble-server --foreground --ini /data/mumble_server_config.ini --set-su-pw swimble-local-acl-fixture >/dev/null 2>&1
fi
docker build --quiet --tag swimble-original-mumble scripts/original-mumble >/dev/null
docker run --rm --detach --name swimble-original --network "container:$server" swimble-original-mumble >/dev/null
for _ in {1..60}; do
  if docker logs "$server" 2>&1 | grep -q 'Original.*Authenticated'; then ready=1; break; fi
  sleep 0.5
done
[[ -n "${ready:-}" ]] || { docker logs swimble-original 2>&1 | tail -20 >&2; echo "The original client did not connect" >&2; exit 1; }
if [[ -n "${BAD_NETWORK:-}" ]]; then
  # What the server sends, to both clients.
  docker run --rm --user root --cap-add NET_ADMIN --network "container:$server" swimble-original-mumble \
    bash -ec "for i in lo eth0; do tc qdisc add dev \$i root netem $BAD_NETWORK; done"
fi
sleep 2 # its audio starts after it has connected
cargo test --manifest-path rust-core/Cargo.toml --locked --test murmur_integration original_mumble_client_interoperates -- --ignored --nocapture
cargo test --manifest-path rust-core/Cargo.toml --locked --test murmur_integration voice_survives_a_udp_outage -- --ignored --nocapture
