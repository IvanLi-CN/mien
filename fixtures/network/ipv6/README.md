# IPv6-only egress fixture

- **Owner:** Proxy gateway / network security maintainers.
- **Purpose:** Prove the product's proxied path reaches an IPv6-only target and
  that the harness makes no direct IPv6 connection to it (`REQ-FP-017`,
  `REQ-PROXY-011`), and run the page-originated management-API probe in the
  server's sandboxed layout (`REQ-PROXY-017`).
- **Commit:** Synthetic IPv6 addresses (`fd00:dead:beef::/64`), a synthetic VLESS
  UUID and a synthetic page. Never commit real node credentials, addresses or
  captures.
- **Generate/fetch:** `run.sh` downloads the pinned Chromium archive and Xray
  zip, verifies both against `docs/contracts/manifests/*-linux-x86_64.json`, and
  builds the harness from the production runtime base. Nothing is committed
  from a run.

## Layout

| Path | Role |
| --- | --- |
| `compose.yaml` | Three containers on one IPv6 network: harness `::10`, node `::11`, target `::12`. |
| `harness.Dockerfile` | Test image from `deploy/docker/build.sh --target runtime-base` plus the verified Chromium/Xray assets and both test binaries (`ipv6_egress`, `network_canary`). |
| `node/config.json` | Controlled Xray VLESS inbound on `[::]:4433` and a freedom outbound. |
| `origin/` | Python HTTP page; binds `[::]` with `IPV6_V6ONLY` and appends every page request's peer to `/hits/hits.jsonl`. The compose service is still named `target`; the directory avoids the repository-wide `**/target/` ignore rule. |
| `run.sh` | Builds, enables Docker IPv6, runs the direct control, captures packets, runs the IPv6 test, then runs the server-layout page probe and asserts both. |

## What the fixture proves

1. A proxied profile launched by the product's `StartProfile` path, with the
   real fingerprint Chromium and the shared Xray engine, loads
   `http://[fd00:dead:beef::12]:8080/page.html`.
2. The target's page, stylesheet and script all arrive from the controlled
   node's IPv6 address (`fd00:dead:beef::11`), and the page's title, CSS and JS
   are read back over CDP.
3. During the proxied phase, a host-side `tcpdump` capture sees zero IPv6
   packets from the harness (`::10`) to the target (`::12`).
4. A direct control request from the harness reaches the target and is recorded
   with the harness source before the capture starts, so the capture and the
   target log are known to see that path.
5. The page-originated loopback probe also runs in the server's sandboxed
   layout: `network_canary` launches a real headless kernel through
   `StartProfile` with `SandboxGate::server(false, None)`, requires
   `isolation=enforced`, and proves the page gets no usable response from the
   live Xray management API while it can read a loopback HTTP control endpoint.

## What it does not prove

- The product server's HTTP control plane, database or manifest admission. The
  tests call `StartProfile` directly with the Linux manifest the container
  ships; the server's embedded-manifest limitation is outside this fixture.
- UDP/WebRTC attempts to hosts other than the target. The capture covers all
  IPv6 packets on the harness-to-target pair; other destinations are covered by
  `network_canary` and the unit tests.
- IPv6 blocking when the node itself cannot proxy IPv6; that branch is the
  `unsupported` manifest refusal covered by `VER-FP-017` unit tests.

## Run

On a Linux host or agent VM with Docker, `cargo`, `jq`, `curl`, `unzip`,
`sha256sum` and `tcpdump`:

```sh
bash fixtures/network/ipv6/run.sh
```

CI runs the same script from the `proxy e2e` job after its existing proxy
test. The script enables Docker IPv6 when the daemon does not have it, which is
why it must run on a disposable runner or the agent VM. Evidence is written to
`target/ipv6-assets/` (both test logs, target hits, packet capture, node log);
the recorded VM runs are in `docs/acceptance/ipv6-egress.md` and
`docs/acceptance/proxy-017.md`.
