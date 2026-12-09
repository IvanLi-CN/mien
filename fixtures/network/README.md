# Network fixtures

- **Owner:** Network security maintainers.
- **Purpose:** Cover IPv6, WebRTC, DoH, and egress-path checks using controlled local targets.
- **Commit:** Authored scenario descriptions and expected redacted observations only; no public-site snapshots, credentials, or host telemetry.
- **Generate/fetch:** Start an isolated local echo/canary service from the test harness; regenerate expected observations from the network contract.

## Contents

- `canary-scenarios.json` — authored WebRTC candidate sets, IPv6 route observations and resolver-state observations, each with the verdict it must produce. Together they pin all three verdict states per control, so neither "not observed" nor "observed absent" can be silently collapsed into the other.
- `ipv6/` — the IPv6-only egress fixture: a compose network with a controlled
  Xray node and an IPv6-only HTTP target, plus a harness that launches a real
  proxied profile and captures harness-to-target packets. It is the
  end-to-end measurement for `VER-FP-017` / `VER-PROXY-011`; run it with
  `bash fixtures/network/ipv6/run.sh` on a disposable Linux Docker host or the
  agent VM.

The rules themselves live in `crates/mien-core/src/network/mod.rs`; the fixtures are its regression corpus. Measured kernel behaviour and its limits are recorded in `docs/spikes/network/README.md`, not here.
