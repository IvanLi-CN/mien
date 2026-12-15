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
import { readFileSync } from "node:fs";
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
    "test:release-policy",
    "test:release-policy-plumbing",
    "rehearsal.mjs",
  ]) {
    assert.ok(scripts.includes(command), `the workflow never runs \`${command}\``);
  }
});

test("the resolution is pinned and reused, not recomputed from a moving main", () => {
  const document = workflow();
  assert.equal(document.jobs["resolve-target"].outputs.source_sha.includes("resolve"), true);
  const reserveCheckout = document.jobs.reserve.steps.find((step) =>
    step.uses?.startsWith("actions/checkout"),
  );
  assert.equal(reserveCheckout.with.ref.includes("needs.resolve-target.outputs.source_sha"), true);
  const stageCheckout = document.jobs["stage-policy"].steps.find((step) =>
    step.uses?.startsWith("actions/checkout"),
  );
  assert.equal(stageCheckout.with.ref.includes("needs.resolve-target.outputs.source_sha"), true);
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

test("no job claims write permission", () => {
  const document = workflow();
  assert.equal(document.permissions.contents, "read");
  for (const [name, job] of Object.entries(document.jobs)) {
    for (const [scope, level] of Object.entries(job.permissions ?? {})) {
      assert.equal(level, "read", `${name} requests ${scope}: ${level}`);
    }
  }
});

test("the workflow does not build, tag, push or publish anything", () => {
  const scripts = allRunScripts(workflow());
  for (const forbidden of [
    "git tag",
    "git push",
    "gh release create",
    "gh release edit",
    "docker push",
    "cargo build",
    "tauri build",
    "bunx tauri",
    "cosign",
    "gh attestation",
    "notarytool",
    "stapler",
  ]) {
    assert.ok(!scripts.includes(forbidden), `the workflow runs \`${forbidden}\``);
  }
});

test("the publish job exists only to fail closed", () => {
  const document = workflow();
  const publish = document.jobs.publish;
  assert.ok(publish, "the publish boundary must exist so it cannot be assumed to have run");
  const body = publish.steps.map((step) => step.run ?? "").join("\n");
  assert.match(body, /exit 1/, "publish must exit non-zero");
  assert.match(body, /not implemented/i);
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
