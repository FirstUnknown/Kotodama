#!/usr/bin/env node
// Build and sign Kotodama_release_manifest.json for the updater.
//
// Example:
//   node scripts/release_manifest.mjs sign --version 5.2.0 --tag v5.2.0 \
//     --exe target/release/kotodama-app.exe --resources resources \
//     --key C:\secure\kotodama_release_signing.key --out C:\release
//
// The private key file contains a 32-byte Ed25519 seed as hex. It must never
// be committed to the repository or uploaded as a release asset.

import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const manifestName = "Kotodama_release_manifest.json";
const signatureName = "Kotodama_release_manifest.sig";
const publicKeyPath = path.join(root, "crates", "kotodama-app", "release_public_key.txt");
const pkcs8Prefix = Buffer.from("302e020100300506032b657004220420", "hex");

function usage() {
  console.error(
    "Usage: node scripts/release_manifest.mjs sign --version X.Y.Z --tag vX.Y.Z " +
      "--exe PATH --resources DIR --key SEED_FILE --out DIR"
  );
}

function parseArgs(argv) {
  if (argv[2] !== "sign") {
    usage();
    process.exit(1);
  }
  const out = {};
  for (let i = 3; i < argv.length; i += 1) {
    const flag = argv[i];
    if (!flag.startsWith("--") || i + 1 >= argv.length) {
      usage();
      process.exit(1);
    }
    out[flag.slice(2)] = argv[i + 1];
    i += 1;
  }
  for (const required of ["version", "tag", "exe", "resources", "key", "out"]) {
    if (!out[required]) {
      console.error(`Missing --${required}`);
      usage();
      process.exit(1);
    }
  }
  return out;
}

function sha256File(file) {
  const hash = crypto.createHash("sha256");
  const fd = fs.openSync(file, "r");
  try {
    const buffer = Buffer.allocUnsafe(1024 * 1024);
    while (true) {
      const read = fs.readSync(fd, buffer, 0, buffer.length, null);
      if (read === 0) break;
      hash.update(buffer.subarray(0, read));
    }
  } finally {
    fs.closeSync(fd);
  }
  return hash.digest("hex");
}

function listFiles(dir, base = dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) listFiles(full, base, out);
    else if (entry.isFile()) out.push(full);
  }
  return out;
}

const options = parseArgs(process.argv);
const version = options.version.trim().replace(/^v/i, "");
if (options.tag !== `v${version}`) {
  console.error("--tag must be v<version> (for example v5.2.0)");
  process.exit(1);
}

const seed = Buffer.from(fs.readFileSync(options.key, "utf8").trim(), "hex");
if (seed.length !== 32) {
  console.error("Signing key must be 32-byte Ed25519 seed as hex");
  process.exit(1);
}
const privateKey = crypto.createPrivateKey({
  key: Buffer.concat([pkcs8Prefix, seed]),
  format: "der",
  type: "pkcs8",
});
const derivedPublic = crypto
  .createPublicKey(privateKey)
  .export({ format: "der", type: "spki" })
  .subarray(-32)
  .toString("hex");
const embeddedPublic = fs.readFileSync(publicKeyPath, "utf8").trim().toLowerCase();
if (derivedPublic !== embeddedPublic) {
  console.error("Signing key does not match crates/kotodama-app/release_public_key.txt");
  process.exit(1);
}

const exePath = path.resolve(options.exe);
const resourcesDir = path.resolve(options.resources);
const outDir = path.resolve(options.out);
fs.mkdirSync(outDir, { recursive: true });

const resources = listFiles(resourcesDir)
  .map((file) => ({ file, relative: path.relative(resourcesDir, file).split(path.sep).join("/") }))
  .sort((a, b) => a.relative.localeCompare(b.relative))
  .map(({ file, relative }) => ({
    path: relative,
    size: fs.statSync(file).size,
    sha256: sha256File(file),
  }));

const manifest = {
  schema: 1,
  version,
  tag: options.tag,
  generated_at: new Date().toISOString(),
  exe_size: fs.statSync(exePath).size,
  exe_sha256: sha256File(exePath),
  resources,
};
const manifestBytes = Buffer.from(`${JSON.stringify(manifest, null, 2)}\n`, "utf8");
const signature = crypto.sign(null, manifestBytes, privateKey).toString("hex");
fs.writeFileSync(path.join(outDir, manifestName), manifestBytes);
fs.writeFileSync(path.join(outDir, signatureName), `${signature}\n`);

console.log(`manifest: ${path.join(outDir, manifestName)}`);
console.log(`signature: ${path.join(outDir, signatureName)}`);
console.log(`version: ${version}; resources: ${resources.length}`);
console.log(`exe_sha256: ${manifest.exe_sha256}`);
