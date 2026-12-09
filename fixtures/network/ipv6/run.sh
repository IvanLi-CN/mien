#!/usr/bin/env bash
# IPv6-only egress fixture driver (`VER-FP-017` / `VER-PROXY-011`).
#
# What this runs:
#   1. builds the harness test binary and a harness image from the production
#      runtime base (same pinned Debian base and Chromium packages);
#   2. enables Docker IPv6 (daemon `ipv6: true`, compose network fd00::/64);
#   3. starts an IPv6-only target and a controlled Xray node;
#   4. proves the direct path works with a control request from the harness,
#      records it, then truncates the target log;
#   5. starts a packet capture for harness -> target and runs the test, which
#      starts a real proxied profile and navigates a real fingerprint kernel to
#      the IPv6-only page through the product's loopback inbound and shared
#      engine;
#   6. requires zero captured direct packets and only node-sourced page hits.
#
# This is Linux-only by construction (Docker IPv6, Linux Chromium, Linux
# manifest). It is wired into the CI `proxy e2e` job. It never runs on the
# developer host; use the agent VM.
#
# Environment:
#   MIEN_XRAY_BIN        optional verified Xray binary; otherwise the pinned zip
#                        is downloaded and sha256-checked.
#   MIEN_IPV6_ASSETS     cache/evidence directory (default target/ipv6-assets)
#   MIEN_IPV6_KEEP=1     leave the compose project up for inspection
#   MIEN_IPV6_IMAGE      harness image tag (default mien-ipv6-harness)
set -euo pipefail

ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../../.." && pwd)
FIXTURE="$ROOT/fixtures/network/ipv6"
COMPOSE="$FIXTURE/compose.yaml"
ASSETS=${MIEN_IPV6_ASSETS:-$ROOT/target/ipv6-assets}
PROJECT=${MIEN_IPV6_PROJECT:-mien-ipv6-e2e}
IMAGE=${MIEN_IPV6_IMAGE:-mien-ipv6-harness}
RUNTIME_BASE=${MIEN_IPV6_RUNTIME_BASE:-mien-ipv6-runtime-base}
export MIEN_IPV6_SECCOMP="$ROOT/deploy/docker/seccomp/chromium.json"
CHROMIUM_ARCHIVE="$ASSETS/chromium.tar.xz"
XRAY_BIN="$ASSETS/xray"
XRAY_ZIP="$ASSETS/xray.zip"
PCAP="$ASSETS/ipv6-egress.pcap"
TEST_LOG="$ASSETS/ipv6-egress-test.log"
HITS_LOG="$ASSETS/ipv6-egress-hits.jsonl"
BUILD_JSON="$ASSETS/ipv6-egress-build.json"
SERVER_PAGE_LOG="$ASSETS/server-page-probe.log"
SERVER_PAGE_BUILD="$ASSETS/server-page-build.json"
CONTEXT_DIR=
CAPTURE_PID=
FAILURES=0

say() { printf '%s\n' "$*"; }
pass() { say "PASS $1"; }
fail() { say "FAIL $1"; FAILURES=$((FAILURES + 1)); }
need() {
  command -v "$1" >/dev/null 2>&1 || {
    say "BLOCKED missing_tool=$1"
    exit 2
  }
}

need docker
need cargo
need jq
need curl
need sha256sum
need unzip
need tcpdump

SUDO=
if [ "$(id -u)" -ne 0 ]; then
  command -v sudo >/dev/null 2>&1 || {
    say 'BLOCKED missing_tool=sudo'
    exit 2
  }
  SUDO=sudo
fi
if ! command -v node >/dev/null 2>&1 && ! command -v bun >/dev/null 2>&1; then
  say 'BLOCKED missing_node: deploy/docker/build.sh needs node or bun'
  exit 2
fi

cleanup() {
  status=$?
  if [ -n "${CAPTURE_PID:-}" ]; then
    $SUDO kill -INT "$CAPTURE_PID" 2>/dev/null || true
    wait "$CAPTURE_PID" 2>/dev/null || true
  fi
  if [ "${MIEN_IPV6_KEEP:-0}" != "1" ]; then
    MIEN_IPV6_IMAGE="$IMAGE" docker compose -f "$COMPOSE" --project-name "$PROJECT" \
      down -v --remove-orphans >/dev/null 2>&1 || true
  else
    say "compose_project_kept=$PROJECT image=$IMAGE"
  fi
  if [ -n "${CONTEXT_DIR:-}" ]; then
    rm -rf "$CONTEXT_DIR"
  fi
  exit "$status"
}
trap cleanup EXIT

mkdir -p "$ASSETS"

say '== assets =='
CHROMIUM_SHA=$(jq -r '.sha256' \
  "$ROOT/docs/contracts/manifests/fingerprint-chromium-148.0.7778.215-linux-x86_64.json")
XRAY_SHA=$(jq -r '.sha256' \
  "$ROOT/docs/contracts/manifests/xray-core-v26.11.9-linux-x86_64.json")
CHROMIUM_URL="https://github.com/adryfish/fingerprint-chromium/releases/download/148.0.7778.215/ungoogled-chromium-148.0.7778.215-1-x86_64_linux.tar.xz"
XRAY_URL="https://github.com/XTLS/Xray-core/releases/download/v26.11.9/Xray-linux-64.zip"

fetch() {
  url=$1
  out=$2
  want=$3
  if [ -f "$out" ] && [ "$(sha256sum "$out" | cut -d' ' -f1)" = "$want" ]; then
    say "asset=$(basename "$out") source=cache sha256=$want"
    return 0
  fi
  say "asset=$(basename "$out") source=download url=$url"
  curl -fsSL --http1.1 --retry 5 --retry-all-errors --retry-delay 2 -o "$out" "$url"
  got=$(sha256sum "$out" | cut -d' ' -f1)
  if [ "$got" != "$want" ]; then
    say "FAIL asset=$(basename "$out") sha256_mismatch expected=$want got=$got"
    exit 1
  fi
  say "asset=$(basename "$out") sha256=$want"
}

fetch "$CHROMIUM_URL" "$CHROMIUM_ARCHIVE" "$CHROMIUM_SHA"
if [ -n "${MIEN_XRAY_BIN:-}" ]; then
  cp "$MIEN_XRAY_BIN" "$XRAY_BIN"
  chmod 0755 "$XRAY_BIN"
  say "xray source=env path=$MIEN_XRAY_BIN sha256=$(sha256sum "$XRAY_BIN" | cut -d' ' -f1)"
else
  fetch "$XRAY_URL" "$XRAY_ZIP" "$XRAY_SHA"
  rm -rf "$ASSETS/xray-unpacked"
  mkdir -p "$ASSETS/xray-unpacked"
  unzip -q -o "$XRAY_ZIP" -d "$ASSETS/xray-unpacked"
  cp "$ASSETS/xray-unpacked/xray" "$XRAY_BIN"
  chmod 0755 "$XRAY_BIN"
  say "xray source=zip sha256=$(sha256sum "$XRAY_BIN" | cut -d' ' -f1)"
fi

say '== test binary =='
cargo test --locked -p mien-core --test ipv6_egress --no-run \
  --message-format=json >"$BUILD_JSON"
TEST_BINARY=$(jq -r \
  'select(.reason == "compiler-artifact" and .target.name == "ipv6_egress" and .executable != null) | .executable' \
  "$BUILD_JSON" | tail -n 1)
if [ -z "$TEST_BINARY" ] || [ ! -x "$TEST_BINARY" ]; then
  say 'FAIL test_binary_missing'
  exit 1
fi
say "test_binary=$TEST_BINARY"

say '== server page probe binary =='
cargo test --locked -p mien-core --test network_canary --no-run \
  --message-format=json >"$SERVER_PAGE_BUILD"
SERVER_PAGE_BINARY=$(jq -r \
  'select(.reason == "compiler-artifact" and .target.name == "network_canary" and .executable != null) | .executable' \
  "$SERVER_PAGE_BUILD" | tail -n 1)
if [ -z "$SERVER_PAGE_BINARY" ] || [ ! -x "$SERVER_PAGE_BINARY" ]; then
  say 'FAIL server_page_binary_missing'
  exit 1
fi
say "server_page_binary=$SERVER_PAGE_BINARY"

say '== runtime base =='
"$ROOT/deploy/docker/build.sh" --target runtime-base --tag "$RUNTIME_BASE" \
  --image-id-file "$ASSETS/runtime-base.id"

say '== harness image =='
CONTEXT_DIR=$(mktemp -d)
cp "$FIXTURE/harness.Dockerfile" "$CONTEXT_DIR/Dockerfile"
cp "$CHROMIUM_ARCHIVE" "$CONTEXT_DIR/chromium.tar.xz"
cp "$XRAY_BIN" "$CONTEXT_DIR/xray"
cp "$TEST_BINARY" "$CONTEXT_DIR/ipv6-egress"
cp "$SERVER_PAGE_BINARY" "$CONTEXT_DIR/network-canary"
cp "$ROOT/docs/contracts/manifests/fingerprint-chromium-148.0.7778.215-linux-x86_64.json" \
  "$CONTEXT_DIR/manifest.json"
docker build \
  --build-arg "RUNTIME_BASE=$RUNTIME_BASE" \
  --build-arg "CHROMIUM_SHA256=$CHROMIUM_SHA" \
  -t "$IMAGE" "$CONTEXT_DIR"

say '== docker ipv6 =='
if docker network create --ipv6 --subnet fd00:dead:beef:ffff::/64 \
  mien-ipv6-probe >/dev/null 2>&1; then
  docker network rm mien-ipv6-probe >/dev/null 2>&1 || true
  say 'docker_ipv6=already-enabled'
else
  docker network rm mien-ipv6-probe >/dev/null 2>&1 || true
  say 'docker_ipv6=configuring daemon'
  DAEMON=/etc/docker/daemon.json
  TMP=$(mktemp)
  if $SUDO test -f "$DAEMON"; then
    $SUDO cat "$DAEMON" \
      | jq '. + {ipv6: true, "fixed-cidr-v6": (."fixed-cidr-v6" // "fd00:dead:beef:1::/64")}' \
      >"$TMP"
  else
    jq -n '{ipv6: true, "fixed-cidr-v6": "fd00:dead:beef:1::/64"}' >"$TMP"
  fi
  $SUDO install -m 0644 "$TMP" "$DAEMON"
  rm -f "$TMP"
  $SUDO systemctl restart docker 2>/dev/null || $SUDO service docker restart
  for i in $(seq 1 60); do
    if docker info >/dev/null 2>&1; then
      break
    fi
    if [ "$i" = 60 ]; then
      say 'FAIL docker_daemon_unavailable_after_restart'
      exit 1
    fi
    sleep 1
  done
  docker network create --ipv6 --subnet fd00:dead:beef:ffff::/64 \
    mien-ipv6-probe >/dev/null
  docker network rm mien-ipv6-probe >/dev/null
  say 'docker_ipv6=enabled'
fi

# Chromium's namespace sandbox needs unprivileged user namespaces. This is the
# same host switch the container acceptance job uses; a host that refuses it
# will fail the product's sandbox gate rather than silently downgrade.
$SUDO sysctl -w kernel.apparmor_restrict_unprivileged_userns=0 >/dev/null 2>&1 || true
$SUDO sysctl -w kernel.unprivileged_userns_clone=1 >/dev/null 2>&1 || true

say '== compose up =='
export MIEN_IPV6_IMAGE="$IMAGE"
docker compose -f "$COMPOSE" --project-name "$PROJECT" up -d target node

health() {
  id=$(docker compose -f "$COMPOSE" --project-name "$PROJECT" ps -q "$1" 2>/dev/null || true)
  if [ -z "$id" ]; then
    printf 'missing'
    return 0
  fi
  docker inspect -f '{{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}}' \
    "$id" 2>/dev/null || printf 'missing'
}
for i in $(seq 1 90); do
  target_health=$(health target)
  node_health=$(health node)
  if [ "$target_health" = healthy ] && [ "$node_health" = healthy ]; then
    break
  fi
  if [ "$i" = 90 ]; then
    say "FAIL services_not_healthy target=$target_health node=$node_health"
    docker compose -f "$COMPOSE" --project-name "$PROJECT" logs target node || true
    exit 1
  fi
  sleep 1
done
say "services_healthy target=$(health target) node=$(health node)"

say '== direct control =='
DIRECT_STATUS=$(docker compose -f "$COMPOSE" --project-name "$PROJECT" \
  run --rm --no-deps --entrypoint curl harness \
  -6 -fsS -o /dev/null -w '%{http_code}' \
  'http://[fd00:dead:beef::12]:8080/page.html')
if [ "$DIRECT_STATUS" = 200 ]; then
  pass 'direct_control_reached_the_ipv6_target'
else
  fail "direct_control_status=$DIRECT_STATUS"
fi
sleep 1
if docker compose -f "$COMPOSE" --project-name "$PROJECT" \
  exec -T target grep -q '"peer": "fd00:dead:beef::10"' /hits/hits.jsonl; then
  pass 'direct_control_was_recorded_from_the_harness_source'
else
  fail 'direct_control_was_recorded_from_the_harness_source'
  docker compose -f "$COMPOSE" --project-name "$PROJECT" \
    exec -T target cat /hits/hits.jsonl || true
fi
docker compose -f "$COMPOSE" --project-name "$PROJECT" \
  exec -T target sh -c ': > /hits/hits.jsonl'

say '== proxied page =='
rm -f "$PCAP"
$SUDO tcpdump -i any -nn -U -w "$PCAP" \
  'ip6 and src fd00:dead:beef::10 and dst fd00:dead:beef::12' \
  >"$ASSETS/tcpdump.log" 2>&1 &
CAPTURE_PID=$!
sleep 2
if ! kill -0 "$CAPTURE_PID" 2>/dev/null; then
  say 'FAIL tcpdump_did_not_start'
  cat "$ASSETS/tcpdump.log" || true
  CAPTURE_PID=
  exit 1
fi

set +e
docker compose -f "$COMPOSE" --project-name "$PROJECT" \
  run --rm --no-deps harness 2>&1 | tee "$TEST_LOG"
TEST_STATUS=${PIPESTATUS[0]}
set -e

$SUDO kill -INT "$CAPTURE_PID" 2>/dev/null || true
wait "$CAPTURE_PID" 2>/dev/null || true
CAPTURE_PID=
PACKETS=$($SUDO tcpdump -r "$PCAP" -nn 2>/dev/null | wc -l | tr -d ' ')
if [ "$PACKETS" -eq 0 ]; then
  pass 'no_direct_ipv6_packets_harness_to_target'
else
  fail "no_direct_ipv6_packets_harness_to_target (captured $PACKETS)"
  $SUDO tcpdump -r "$PCAP" -nn 2>/dev/null | head -20 || true
fi

docker compose -f "$COMPOSE" --project-name "$PROJECT" logs node \
  >"$ASSETS/node.log" 2>&1 || true
if grep -q 'accepted tcp:\[fd00:dead:beef::12\]:8080' "$ASSETS/node.log"; then
  pass 'node_log_shows_the_ipv6_target_hop'
else
  say "node_log_target_hop=not_matched (see $ASSETS/node.log)"
fi

docker compose -f "$COMPOSE" --project-name "$PROJECT" \
  exec -T target cat /hits/hits.jsonl >"$HITS_LOG"
HIT_COUNT=$(wc -l <"$HITS_LOG" | tr -d ' ')
say "target_hits=$HIT_COUNT"
if grep -q '"path": "/page.html"' "$HITS_LOG" \
  && grep -q '"path": "/style.css"' "$HITS_LOG" \
  && grep -q '"path": "/app.js"' "$HITS_LOG"; then
  pass 'page_and_subresources_reached_the_target'
else
  fail 'page_and_subresources_reached_the_target'
  cat "$HITS_LOG" || true
fi
if grep -q '"peer": "fd00:dead:beef::10"' "$HITS_LOG"; then
  fail 'no_direct_connection_from_the_harness'
else
  pass 'no_direct_connection_from_the_harness'
fi
PEERS=$(jq -r '.peer' "$HITS_LOG" 2>/dev/null | sort -u | tr '\n' ' ')
if [ "$PEERS" = "fd00:dead:beef::11 " ]; then
  pass "all_page_requests_arrived_from_the_node peers=$PEERS"
else
  fail "all_page_requests_arrived_from_the_node peers=$PEERS"
fi

if [ "$TEST_STATUS" -ne 0 ]; then
  fail "ipv6_egress_test_exit=$TEST_STATUS"
fi
if grep -q '^skipped:' "$TEST_LOG"; then
  fail 'ipv6_egress_test_skipped'
fi
if grep -q 'test result: ok' "$TEST_LOG"; then
  pass 'ipv6_egress_test'
else
  fail 'ipv6_egress_test'
fi

# VER-PROXY-017: the same page-originated probe, but the kernel is launched by
# the product's server start path inside this container's namespace sandbox.
say '== server sandbox page probe =='
set +e
docker compose -f "$COMPOSE" --project-name "$PROJECT" \
  run --rm --no-deps --entrypoint /usr/local/bin/network-canary harness \
  a_page_in_the_server_sandbox_cannot_reach_the_engine_management_api \
  --nocapture --test-threads=1 2>&1 | tee "$SERVER_PAGE_LOG"
SERVER_PAGE_STATUS=${PIPESTATUS[0]}
set -e
if [ "$SERVER_PAGE_STATUS" -ne 0 ]; then
  fail "server_page_probe_exit=$SERVER_PAGE_STATUS"
elif grep -q '^BLOCKED' "$SERVER_PAGE_LOG"; then
  fail 'server_page_probe_blocked'
elif grep -q '^skipped:' "$SERVER_PAGE_LOG"; then
  fail 'server_page_probe_skipped'
elif grep -q 'test result: ok' "$SERVER_PAGE_LOG" \
  && grep -q '\[ver-proxy-017\] page=no-usable-response' "$SERVER_PAGE_LOG"; then
  pass 'server_page_probe'
else
  fail 'server_page_probe'
fi

if [ "$FAILURES" -eq 0 ]; then
  say "RESULT PASS evidence=$TEST_LOG hits=$HITS_LOG pcap=$PCAP node_log=$ASSETS/node.log server_page=$SERVER_PAGE_LOG"
  exit 0
else
  say "RESULT FAIL ($FAILURES failure(s)) evidence=$TEST_LOG server_page=$SERVER_PAGE_LOG"
  exit 1
fi
