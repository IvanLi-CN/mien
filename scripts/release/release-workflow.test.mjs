// PKG-009: the workflow must actually call the tested policy, and must not pretend
// to publish.
//
// The policy rules are tested above; this file tests the wiring. A workflow that
// stopped calling `resolve`, `check-manifest`, `check-attestation` or
// `check-secrets` would leave every rule green in tests and unenforced in
// production, which is the failure mode PKG-009 exists to prevent. It also asserts
// the negative: no job builds, tags, pushes or publishes, and the one job that
// would publish fails closed.
import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { parse } from "yaml";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, "..", "..");
const WORKFLOW = path.join(ROOT, ".github", "workflows", "release.yml");
const CI_MAIN = path.join(ROOT, ".github", "workflows", "ci-main.yml");
const REPRODUCIBILITY = path.join(ROOT, ".github", "workflows", "reproducibility.yml");

const workflow = () => parse(readFileSync(WORKFLOW, "utf8"));

/** Every `run:` body in the workflow, joined, for command assertions. */
function allRunScripts(document) {
  const scripts = [];
  for (const job of Object.values(document.jobs ?? {})) {
    for (const step of job.steps ?? []) {
      if (typeof step.run === "string") scripts.push(step.run);
    }
  }
  return scripts.join("\n");
}

test("the only trigger is workflow_dispatch with a required release_target", () => {
  const document = workflow();
  assert.equal(document.on.workflow_dispatch.inputs.release_target.required, true);
  assert.equal(document.on.workflow_dispatch.inputs.release_target.default, undefined);
  // A second input would allow a `mode`/`impact` alias the policy forbids.
  assert.deepEqual(Object.keys(document.on.workflow_dispatch.inputs), ["release_target"]);
  assert.deepEqual(Object.keys(document.on), ["workflow_dispatch"]);
});

test("release runs are serialized and never cancelled", () => {
  const document = workflow();
  assert.equal(document.concurrency.group, "release");
  assert.equal(document.concurrency["cancel-in-progress"], false);
});

test("every policy rule is invoked by the workflow", () => {
  const scripts = allRunScripts(workflow());
  for (const command of [
    "release-policy.mjs resolve",
    "release-policy.mjs bind-reservation",
    "release-policy.mjs check-manifest",
    "release-policy.mjs check-attestation",
    "release-policy.mjs check-secrets",
    "release-policy.mjs reserve-plan",
    "release-policy.mjs write-identity",
    "release-policy.mjs check-identity",
    "release-policy.mjs check-manual-test",
    "test:release-policy",
    "test:release-policy-plumbing",
    "rehearsal.mjs",
  ]) {
    assert.ok(scripts.includes(command), `the workflow never runs \`${command}\``);
  }
});

// The image is built from the resolution's source commit; on a recovery main has
// moved, so `GITHUB_SHA` names a commit these bytes were not built from. The tag has
// to name the built commit, which is what CI.md:112 says `sha-<commit>` means.
test("docker-amd64 tags the image with the commit it built", () => {
  const job = workflow().jobs["docker-amd64"];
  const body = (job.steps ?? []).map((step) => step.run ?? "").join("\n");
  assert.match(body, /sha-\$\{SOURCE_SHA::12\}/, "the tag names the resolved source");
  assert.doesNotMatch(body, /sha-\$\{GITHUB_SHA::12\}/, "the dispatched ref is not the build");
  const push = (job.steps ?? []).find((step) => /docker buildx build/.test(step.run ?? ""));
  assert.ok(push, "the image build step must exist");
  assert.equal(
    push.env?.SOURCE_SHA,
    "${{ needs.resolve-target.outputs.source_sha }}",
    "the tag value comes from the resolution",
  );
});

// The image attestation is pushed to the registry, and the action takes that
// registry's credentials from the Docker config: it declares no
// registry-username/registry-password inputs, so passing them authenticates nothing.
// Without a login the push failed with "No credentials found for registry ghcr.io"
// after the release files were already attested (run 49771267388), which left the
// draft staged and unpublishable.
// `imagetools create` wraps a single-platform image in a manifest list, so the tag's
// own digest is the list's; comparing it to the image digest rejected a promotion that
// was correct (run 49795086913). What has to match is the linux/amd64 child, an
// existing tag is never overwritten, and the promotion record is written with jq's
// `--arg tag` (there is no `--tag` option, so that line had never run).
test("promote-docker reads the platform manifest and never overwrites a published tag", () => {
  const body = (workflow().jobs["promote-docker"].steps ?? [])
    .map((step) => step.run ?? "")
    .join("\n");
  assert.match(body, /Manifest\.Manifests/, "the tag is a manifest list; read one level down");
  assert.match(body, /platform\.architecture == "amd64"/);
  assert.match(body, /promotion-conflict/, "an existing tag must not be overwritten");
  // The guard is the published claim, not the tag's existence. An attempt that
  // promoted and then died leaves the tag on bytes nobody released, and the package
  // versions behind `/user/packages` cannot be deleted with the workflow token, so
  // refusing every existing tag made such a version unreleasable.
  assert.match(
    body,
    /select\(\.draft == false\) \| \.tag_name/,
    "the claim is read from the published releases",
  );
  assert.match(body, /grep -qxE "v\?\$VERSION"/, "the claim has to name this version");
  assert.match(body, /promotion-replace:/, "an unclaimed tag is replaced");
  assert.match(body, /replaced/, "the record keeps the digest it displaced");
  assert.match(body, /--arg tag/, "the promotion record uses jq --arg tag");
  assert.doesNotMatch(body, /--tag "\$VERSION"/, "jq has no --tag option");
  assert.doesNotMatch(
    body,
    /--format '\{\{json \.Manifest\}\}'/,
    "the tag's own digest is the list's, not the image's",
  );
});

test("the image attestation logs in to the registry it pushes to", () => {
  const steps = workflow().jobs.attest.steps ?? [];
  const push = steps.findIndex(
    (step) =>
      (step.uses ?? "").startsWith("actions/attest-build-provenance") &&
      step.with?.["push-to-registry"] === true,
  );
  assert.ok(push !== -1, "the container attestation must push to the registry");
  const login = steps.findIndex((step) => /docker login ghcr\.io/.test(step.run ?? ""));
  assert.ok(login !== -1, "a registry login must exist in the attest job");
  assert.ok(login < push, "the login must run before the attestation that needs it");
  assert.deepEqual(
    steps.filter((step) => "registry-username" in (step.with ?? {})),
    [],
    "the action declares no registry credential inputs",
  );
});

// A recovery builds the reservation's source, and main moves whenever anything else
// merges. Reading the facts of the dispatched HEAD rejected a recovery still bound to
// a green commit (main-not-green: no CI Main run for the bound sha, run 49762145248),
// so the facts are read for the commit the run will build.
test("resolve-target reads the facts of the commit the run will build", () => {
  const steps = workflow().jobs["resolve-target"].steps ?? [];
  const planStep = steps.find((step) => /release-policy\.mjs plan/.test(step.run ?? ""));
  assert.ok(planStep, "the bound source must be planned before the facts are read");
  assert.match(planStep.run, /--releases artifacts\/releases\.json/);
  const facts = steps.find((step) => /github-facts\.mjs main/.test(step.run ?? ""));
  assert.ok(facts, "the facts step must exist");
  assert.match(facts.run, /artifacts\/plan\.json/, "the facts come from the planned source");
  assert.doesNotMatch(facts.run, /git rev-parse HEAD/, "the facts are not the dispatched HEAD");
  assert.ok(
    steps.indexOf(planStep) < steps.indexOf(facts),
    "the plan runs before the facts it selects",
  );
});

test("the resolution is pinned and reused, not recomputed from a moving main", () => {
  const document = workflow();
  assert.equal(document.jobs["resolve-target"].outputs.source_sha.includes("resolve"), true);
  const reserveCheckout = document.jobs.reserve.steps.find((step) =>
    step.uses?.startsWith("actions/checkout"),
  );
  assert.equal(reserveCheckout.with.ref.includes("needs.resolve-target.outputs.source_sha"), true);
  // Every job that touches a source file checks out the bound commit. A job on a
  // moving ref could build bytes the resolution never named.
  for (const name of [
    "reserve",
    "macos-arm64",
    "docker-amd64",
    "stage-release",
    "attest",
    "gate-release",
    "release",
    "verify-release",
  ]) {
    const checkout = document.jobs[name].steps.find((step) =>
      step.uses?.startsWith("actions/checkout"),
    );
    assert.ok(checkout, `${name} must check out the bound commit`);
    assert.ok(
      String(checkout.with?.ref ?? "").includes("needs.resolve-target.outputs.source_sha"),
      `${name} must check out the dispatched source SHA`,
    );
  }
});

test("the release environment holds no signing credential beyond reading a declared list", () => {
  // Only the resolution job knows about secrets, and only `secrets.GITHUB_TOKEN`,
  // which is the API token rather than a release credential.
  const declared = JSON.parse(
    readFileSync(path.join(ROOT, ".github", "release-environment-secrets.json"), "utf8"),
  );
  assert.deepEqual(declared, ["TAURI_SIGNING_PRIVATE_KEY", "TAURI_SIGNING_PRIVATE_KEY_PASSWORD"]);
  const text = readFileSync(WORKFLOW, "utf8");
  for (const forbidden of [
    "APPLE_CERTIFICATE",
    "APPLE_ID",
    "APPLE_TEAM_ID",
    "APPLE_PASSWORD",
    "NOTARY",
  ]) {
    assert.ok(!text.includes(forbidden), `the workflow references ${forbidden}`);
  }
});

// Writing is the point of a release pipeline, so the rule is not "nobody writes"
// but "each job writes exactly what it is responsible for". A job that quietly
// gained `contents: write` could rewrite a release it did not build.
test("write access belongs to the job that needs it, and to no other", () => {
  const document = workflow();
  assert.equal(document.permissions.contents, "read");
  const expected = {
    // Draft releases are visible only with push access, and the recovery rule is a
    // read of them. Without it the listing is empty, so every dispatch invents a new
    // identity and leaves another `mien-reservation-*` draft behind. The job still
    // only reads; this is the scope that reading drafts costs.
    "resolve-target": {
      contents: "write",
      checks: "read",
      "pull-requests": "read",
      actions: "read",
      packages: "read",
    },
    reserve: { contents: "write" },
    "stage-release": { contents: "write" },
    "docker-amd64": { contents: "read", packages: "write" },
    "promote-docker": { contents: "read", packages: "write" },
    // push-to-registry writes the image attestation to GHCR.
    attest: {
      contents: "read",
      "id-token": "write",
      attestations: "write",
      packages: "write",
    },
    release: { contents: "write" },
    // CI.md §7: the verification job flags a bad release, so it needs the release
    // and an issue; it is not a publication path (it sets prerelease, never draft).
    "verify-release": { contents: "write", issues: "write" },
  };
  for (const [name, wanted] of Object.entries(expected)) {
    assert.deepEqual(document.jobs[name].permissions, wanted, `${name} permissions moved`);
  }
  for (const [name, job] of Object.entries(document.jobs)) {
    if (Object.hasOwn(expected, name)) continue;
    for (const [scope, level] of Object.entries(job.permissions ?? {})) {
      assert.equal(level, "read", `${name} must not request ${scope}: ${level}`);
    }
  }
});

// Pinning the map is not enough: the requirement follows from the step. A job that
// writes attestations to a registry needs packages: write, and the failure shows
// up only when a real release reaches that step.
test("every job that pushes attestations to the registry can write packages", () => {
  const pushing = [];
  for (const [name, job] of Object.entries(workflow().jobs)) {
    if (!JSON.stringify(job.steps ?? []).includes("push-to-registry")) continue;
    pushing.push(name);
    assert.equal(
      job.permissions?.packages,
      "write",
      `${name} pushes to the registry without packages: write`,
    );
  }
  assert.deepEqual(pushing, ["attest"], "the registry push moved; re-check its permission");
});

// Publication happens once. If a second job could flip `draft` to false or create
// a tag, the evidence gates in `release` would only cover one of the two paths.
test("the only publishing step is `release`, and evidence gates it", () => {
  const document = workflow();
  const publishing = [];
  for (const [name, job] of Object.entries(document.jobs)) {
    const body = (job.steps ?? []).map((step) => step.run ?? "").join("\n");
    if (/draft=false|gh release create|git tag /.test(body)) publishing.push(name);
  }
  assert.deepEqual(publishing, ["release"], "publication must happen in exactly one job");

  const release = (document.jobs.release.steps ?? []).map((step) => step.run ?? "").join("\n");
  assert.match(release, /check-manual-test/, "release must check the manual DMG record");
  assert.match(release, /updater-signature\.mjs/, "release must verify the updater signature");
  assert.match(release, /tag-source-mismatch/, "release must refuse a tag on another commit");

  const needs = document.jobs.release.needs;
  for (const need of ["gate-release", "attest", "promote-docker", "stage-release"]) {
    assert.ok(needs.includes(need), `release must wait for ${need}`);
  }
});

// PKG-003: the signature has to cover the archive that ships. `build-bundle.sh`
// cannot sign it — the archive does not exist until it runs — so the job that
// builds it signs it, and `release` only re-checks the result. A pinned signer
// keeps the meaning of a published signature stable between runs.
test("macos-arm64 signs the updater archive it ships", () => {
  const job = workflow().jobs["macos-arm64"];
  const steps = job.steps ?? [];
  const body = steps.map((step) => step.run ?? "").join("\n");
  assert.match(body, /signer sign/, "the archive must be signed where it is built");
  assert.match(body, /@tauri-apps\/cli@\d+\.\d+\.\d+/, "the signer version must be pinned");
  assert.match(
    body,
    /platforms\["darwin-aarch64"\]\.signature/,
    "the result must reach latest.json",
  );
  assert.match(body, /updater-signature\.mjs/, "the signature must be verified before shipping");
  const signing = steps.find((step) => /signer sign/.test(step.run ?? ""));
  assert.deepEqual(
    Object.keys(signing.env ?? {}).sort(),
    ["TAURI_SIGNING_PRIVATE_KEY", "TAURI_SIGNING_PRIVATE_KEY_PASSWORD"],
    "the key comes from the two Tauri environment variables, never the command line",
  );
});

// The DMG name asserts aarch64 and the policy accepts only that name. The runner is
// Intel because arm64 hosted capacity here loses the job two times in three, so the
// binary is cross-compiled and the claim has to be checked on the bytes — asserting
// on `uname -m` would either wait for a machine that never arrives or reject the
// Intel runner that builds the right artefact.
test("macos-arm64 cross-builds aarch64 and checks the claim on the binary", () => {
  const body = (workflow().jobs["macos-arm64"].steps ?? [])
    .map((step) => step.run ?? "")
    .join("\n");
  assert.match(body, /rustup target add aarch64-apple-darwin/);
  assert.match(body, /desktop-build --target aarch64-apple-darwin/);
  assert.match(body, /src-tauri\/target\/aarch64-apple-darwin\/release\/mien-desktop/);
  assert.match(body, /descr=\$\(file "\$binary"\)/);
  assert.match(body, /\*arm64\*\)/);
  assert.ok(!body.includes("uname -m"), "the host architecture is not the claim");
});

// PKG-003 read from the consumer's side. `release` checks the staged copy, but what
// users download is the published asset; if the two ever diverge, an update fails
// verification days after release instead of here.
test("verify-release checks the published updater manifest, not just the staged one", () => {
  const body = (workflow().jobs["verify-release"].steps ?? [])
    .map((step) => step.run ?? "")
    .join("\n");
  assert.match(body, /--manifest published\/latest\.json/);
  assert.match(body, /--public-key deploy\/updater\.pubkey/);
  assert.match(body, /--payload "\$payload"/);
});

// The Docker half is two different claims: the build produced a digest, and the
// promotion moved that digest without rebuilding. Mixing them would let a rebuild
// be published under a digest the reproducibility evidence never covered.
test("the image is built once and promoted, never rebuilt", () => {
  const document = workflow();
  const promote = (document.jobs["promote-docker"].steps ?? [])
    .map((step) => step.run ?? "")
    .join("\n");
  assert.match(promote, /imagetools create/, "promotion must copy the verified digest");
  assert.ok(!promote.includes("buildx build"), "promotion must not rebuild");
  assert.match(promote, /promotion-mismatch/, "promotion must re-read the tag it wrote");

  const docker = (document.jobs["docker-amd64"].steps ?? [])
    .map((step) => step.run ?? "")
    .join("\n");
  assert.match(docker, /--push/, "the image has to reach the registry to have a digest");
  assert.match(docker, /containerimage\.digest/, "the digest must come from builder metadata");
});

// SHA256SUMS is the artifact users check, so it has to be produced from the final
// file set — after the identity record that it must also cover.
test("stage-release recomputes every digest and attaches the artifacts", () => {
  const document = workflow();
  const body = (document.jobs["stage-release"].steps ?? [])
    .map((step) => step.run ?? "")
    .join("\n");
  assert.match(body, /release-manifest\.mjs/);
  assert.match(body, /write-identity/);
  // Written outside `assets` and moved in: a redirect into the tree that `find`
  // is walking is one file read and written in the same pipeline.
  assert.match(body, /sha256sum > "\$RUNNER_TEMP\/sums"/);
  assert.match(body, /mv "\$RUNNER_TEMP\/sums" assets\/SHA256SUMS/);
  assert.match(body, /check-identity/);
  assert.match(body, /uploads\.github\.com/);
});

// Recovery re-runs single jobs. An artifact name that encodes the attempt makes the
// dependent job ask for a name the earlier attempt never produced — that is how the
// first 0.1.0 dispatch died at stage-release with "Artifact not found for name:
// release-reserved-...-2". One name, replaced in place.
test("release artifacts keep one name across attempts", () => {
  const document = workflow();
  let uploads = 0;
  for (const [job, entry] of Object.entries(document.jobs)) {
    for (const step of entry.steps ?? []) {
      if (!String(step.uses ?? "").startsWith("actions/upload-artifact")) continue;
      uploads += 1;
      assert.equal(step.with?.overwrite, true, `${job} must overwrite its artifact`);
      assert.ok(
        !String(step.with?.name ?? "").includes("run_attempt"),
        `${job} artifact name must not encode the attempt`,
      );
    }
  }
  assert.ok(uploads >= 8, "the release chain uploads every stage's record");
});

// A draft release is visible only to a token with push access, and recovery depends on
// seeing one. With a read token the listing is `[]`, so the resolver called a live
// reservation a new identity and created a second draft for the same version — the two
// `mien-reservation-0.1.0-*` drafts from 2026-12-15. Reading is all these jobs do; the
// write scope is what reading a draft costs.
test("jobs that read the draft reservation hold a write-scoped token", () => {
  const document = workflow();
  const readers = [];
  for (const [job, entry] of Object.entries(document.jobs)) {
    const body = JSON.stringify(entry.steps ?? []);
    if (!/releases\?per_page|releases\/\$RESERVATION_ID|RESERVATION_ID/.test(body)) continue;
    // `promote-docker` asks the opposite question: whether a *published* release already
    // claims the version. Drafts have to stay invisible to that answer — a write token
    // there would only blur it — and it never resolves a reservation.
    if (/published-tags\.txt/.test(body)) {
      assert.doesNotMatch(body, /RESERVATION_ID/, "the claim check never reads a reservation");
      assert.equal(entry.permissions?.contents, "read", `${job} only needs the published releases`);
      continue;
    }
    readers.push(job);
    assert.equal(entry.permissions?.contents, "write", `${job} must be able to see draft releases`);
  }
  assert.ok(readers.includes("resolve-target"), "the resolver lists the baseline releases");
});

// The upgrade half of the manual test cannot exist for 0.1.0, so `release` counts
// published releases before granting the exemption: the draft body is what a person
// wrote, the listing is what is true.
test("only a first release may record the upgrade as not applicable", () => {
  const step = workflow().jobs.release.steps.find((entry) =>
    /Manual DMG test/.test(entry.name ?? ""),
  );
  assert.ok(step, "the release job records a manual DMG test");
  assert.match(step.run, /releases\?per_page=100/, "the count comes from the release listing");
  assert.match(step.run, /draft==false/, "the current draft is not a published release");
  // The assignment above proves nothing about the call: assert the expansion that
  // actually reaches `check-manual-test`.
  const call = step.run.slice(step.run.indexOf("check-manual-test"));
  assert.match(call, /"\$\{first_release\[@\]\}"/, "the flag reaches the check");
});

// CI.md §7: a failed verification must neither leave a stable-looking release nor
// fail silently, so the job flags the release and files an issue naming the run.
// A composite action takes a narrower step schema than a workflow, and a key it does
// not allow fails at *load* time for every job that calls the action - "Unexpected
// value 'timeout-minutes'" took down five jobs in eight seconds with no step of the
// action ever running. Cheaper to reject the key here than in a run.
test("composite actions use only the step keys GitHub accepts", () => {
  const allowed = new Set([
    "name",
    "id",
    "if",
    "uses",
    "run",
    "shell",
    "env",
    "with",
    "working-directory",
    "continue-on-error",
  ]);
  const directory = path.join(ROOT, ".github", "actions");
  const actions = readdirSync(directory).filter((name) =>
    existsSync(path.join(directory, name, "action.yml")),
  );
  assert.ok(actions.length > 0, "the repository ships composite actions");
  for (const name of actions) {
    const document = parse(readFileSync(path.join(directory, name, "action.yml"), "utf8"));
    assert.equal(document.runs?.using, "composite", `${name} is a composite action`);
    for (const step of document.runs.steps ?? []) {
      for (const key of Object.keys(step)) {
        assert.ok(
          allowed.has(key),
          `${name} step ${step.name ?? step.uses} uses a key GitHub rejects there: ${key}`,
        );
      }
    }
  }
});

test("verify-release invalidates the release instead of failing quietly", () => {
  const body = (workflow().jobs["verify-release"].steps ?? [])
    .map((step) => step.run ?? "")
    .join("\n");
  assert.match(body, /RELEASE_INVALID/);
  assert.match(body, /prerelease=true/);
  assert.match(body, /gh issue create/);
});

// GATE-001 evidence is produced by `CI Main` and consumed here. Depending on
// `stage-policy` (which fails by design for a new identity) would keep the gate
// from ever running, and reading a report the job did not bind to the dispatched
// SHA would let one commit's evidence approve another's release.
test("gate-release consumes the CI Main report instead of depending on stage-policy", () => {
  const document = workflow();
  const gate = document.jobs["gate-release"];
  assert.ok(gate, "gate-release must exist");
  const needs = Array.isArray(gate.needs) ? gate.needs : [gate.needs];
  assert.deepEqual(needs, ["resolve-target"], "gate-release must only need the resolved target");
  assert.ok(!needs.includes("stage-policy"), "gate-release must not depend on stage-policy");

  const downloads = gate.steps.filter((step) => step.uses?.startsWith("actions/download-artifact"));
  const report = downloads.find((step) =>
    String(step.with?.name ?? "").startsWith("release-gate-"),
  );
  assert.ok(report, "gate-release must download the release-gate report artifact");
  assert.ok(
    report.with.name.includes("needs.resolve-target.outputs.source_sha"),
    "the artifact name must be pinned to the dispatched source SHA",
  );
  assert.ok(
    String(report.with["run-id"] ?? "").includes("steps.main.outputs.run_id"),
    "the download must target the CI Main run recorded in artifacts/main.json",
  );

  const scripts = gate.steps.map((step) => step.run ?? "").join("\n");
  assert.match(scripts, /\.ci_main\.head_sha == \$sha/, "the CI Main run must be for this SHA");
  assert.match(scripts, /\.source_sha == \$sha/, "the report must be for this SHA");
  assert.match(scripts, /release-gate --check/, "the report must be checked by GATE-001");
});

test("CI Main produces the release-gate artifact that release.yml downloads", () => {
  const main = parse(readFileSync(CI_MAIN, "utf8"));
  const job = main.jobs["gate-evidence"];
  assert.ok(job, "ci-main.yml must have a gate-evidence job");
  const needs = Array.isArray(job.needs) ? job.needs : [job.needs];
  assert.deepEqual(
    [...needs].sort(),
    ["repro", "soak", "verify"],
    "evidence must follow every test job",
  );

  const scripts = (job.steps ?? []).map((step) => step.run ?? "").join("\n");
  assert.match(scripts, /evidence-from-tests\.mjs/);
  for (const flag of [
    "--map docs/release/id-map.json",
    "--results",
    "--node-results",
    "--ui-results",
    "--playwright-results",
    "--shell-results",
  ]) {
    assert.ok(scripts.includes(flag), `the evidence job never passes ${flag}`);
  }
  assert.match(scripts, /--source-sha "\$GITHUB_SHA"/);
  // release.yml 是唯一消费方：它按 SHA 取这份报告并交给 GATE-001。若 CI Main 只
  // 生成不校验，fail 条目会随报告一起被静默上传。
  assert.match(scripts, /gate\.mjs --check/, "CI Main must check the report it publishes");

  const upload = (job.steps ?? []).find((step) => step.uses?.startsWith("actions/upload-artifact"));
  assert.ok(upload, "the evidence job must upload the report");
  assert.match(upload.with.name, /^release-gate-\$\{\{ github\.sha \}\}$/);
});

// PRD-ACC-010 has a Docker half, and it is evidence only if the comparison runs on
// the released commit and its verdict reaches the report that gate-release reads.
// Release accepts only the report CI Main produced for the target SHA, so the
// workflow has to be callable from there, and the verdict has to be a PASS line,
// which is the shape evidence-from-tests.mjs already merges from shell sources.
test("CI Main runs the production image comparison and records its verdict", () => {
  const main = parse(readFileSync(CI_MAIN, "utf8"));
  const repro = main.jobs.repro;
  assert.ok(repro, "ci-main.yml must run the reproducibility workflow");
  assert.equal(
    repro.uses,
    "./.github/workflows/reproducibility.yml",
    "the repro job must call the workflow that compares two clean production builds",
  );

  const workflow = parse(readFileSync(REPRODUCIBILITY, "utf8"));
  assert.ok(
    Object.hasOwn(workflow.on ?? {}, "workflow_call"),
    "the workflow must declare workflow_call, or CI Main cannot run it on a commit",
  );

  // A digest equality can only be claimed by the comparison, never by a build, so
  // the line has to come from compare-production after repro-compare.mjs accepted it.
  const compare = workflow.jobs["compare-production"];
  assert.ok(compare, "reproducibility.yml must compare the two builds");
  const runs = (compare.steps ?? []).map((step) => (step.run ?? "").trim()).join("\n");
  assert.match(
    runs,
    /PASS production_image_digest_equal_across_two_independent_builders/,
    "the comparison must write the PASS line the gate maps to PRD-ACC-010",
  );

  const upload = (compare.steps ?? []).find((step) =>
    String(step.with?.name ?? "").startsWith("gate-evidence-"),
  );
  assert.ok(
    upload,
    "the verdict must be uploaded under the gate-evidence prefix that CI Main merges",
  );
});
