#!/usr/bin/env node
// The macOS inputs a release build is validated against.
//
// The Docker image pins its inputs in `dockerfile.mjs`; the desktop build had no
// equivalent, so `binaries.kernel` / `binaries.xray` in the release manifest had
// no source of truth and could only be filled in by hand. These are the same two
// builds `ci-reusable.yml` exercises on Linux, for darwin/arm64.
//
// `sha256` is the digest of the downloaded asset, which is what makes a download
// trusted. `record` then hashes the extracted binary, because that is what the
// release manifest and the attestation name.
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";

const SHA256_RE = /^[0-9a-f]{64}$/;

export const MACOS_ASSETS = {
  kernel: {
    key: "kernel",
    name: "ungoogled-chromium_148.0.7778.215-1.1_macos.dmg",
    version: "148.0.7778.215",
    platform: "darwin-arm64",
    url: "https://github.com/adryfish/fingerprint-chromium/releases/download/148.0.7778.215/ungoogled-chromium_148.0.7778.215-1.1_macos.dmg",
    sha256: "b72f091e2e1a7583eed389c4b8e3534ed355e568af8c8bbf8fc30a25e23ca679",
  },
  xray: {
    key: "xray",
    name: "Xray-macos-arm64-v8a.zip",
    version: "26.11.9",
    platform: "darwin-arm64",
    url: "https://github.com/XTLS/Xray-core/releases/download/v26.11.9/Xray-macos-arm64-v8a.zip",
    sha256: "233f0c66681cd0726f81a6b2b6ed6a5710869e312047b522e46ed53035bebd26",
  },
};

export function sha256File(file) {
  return createHash("sha256").update(readFileSync(file)).digest("hex");
}

/** The record `release-manifest.mjs --kernel/--xray` consumes. */
export function assetRecord(asset, { assetPath, binaryPath }) {
  const assetDigest = sha256File(assetPath);
  if (assetDigest !== asset.sha256) {
    throw new Error(
      `asset-mismatch: ${asset.name} is ${assetDigest}, pinned ${asset.sha256}. Refusing to record an unverified download.`,
    );
  }
  const binaryDigest = sha256File(binaryPath);
  if (!SHA256_RE.test(binaryDigest)) {
    throw new Error(`binary-digest-invalid: ${binaryPath} produced ${binaryDigest}`);
  }
  return {
    key: asset.key,
    name: asset.name,
    version: asset.version,
    platform: asset.platform,
    url: asset.url,
    // The archive is the artifact the release ships and attests, so it is what
    // `binaries.<key>.sha256` names. The extracted executable is recorded next
    // to it: that is the byte the runtime actually launches.
    sha256: asset.sha256,
    binary_sha256: binaryDigest,
    binary: path.basename(binaryPath),
  };
}

const USAGE = `usage:
  macos-assets.mjs print
  macos-assets.mjs record --key kernel|xray --asset <downloaded file> --binary <extracted binary> --out <record.json>
`;

function parseArgs(argv) {
  const options = {};
  const positional = [];
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (!arg.startsWith("--")) {
      positional.push(arg);
      continue;
    }
    const key = arg.slice(2);
    const next = argv[index + 1];
    if (next === undefined || next.startsWith("--")) {
      options[key] = true;
      continue;
    }
    options[key] = next;
    index += 1;
  }
  return { command: positional[0] ?? null, options };
}

export function main(argv = process.argv.slice(2)) {
  const { command, options } = parseArgs(argv);
  if (command === "print") {
    for (const asset of Object.values(MACOS_ASSETS)) {
      console.log([asset.key, asset.name, asset.url, asset.sha256, asset.version].join("\t"));
    }
    return 0;
  }
  if (command === "record") {
    const asset = MACOS_ASSETS[options.key];
    if (!asset || typeof options.asset !== "string" || typeof options.binary !== "string") {
      console.error(USAGE);
      return 2;
    }
    let record;
    try {
      record = assetRecord(asset, { assetPath: options.asset, binaryPath: options.binary });
    } catch (error) {
      console.error(error.message);
      return 1;
    }
    const text = `${JSON.stringify(record, null, 2)}\n`;
    console.log(text);
    if (typeof options.out === "string") {
      const resolved = path.resolve(options.out);
      mkdirSync(path.dirname(resolved), { recursive: true });
      writeFileSync(resolved, text);
    }
    return 0;
  }
  console.error(USAGE);
  return 2;
}

if (
  process.argv[1] &&
  path.resolve(process.argv[1]) === path.resolve(new URL(import.meta.url).pathname)
) {
  process.exitCode = main();
}
