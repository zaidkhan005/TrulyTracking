// Build one platform entry for the FocusLedger desktop updater manifest.
// Usage: node updater-fragment.mjs --version 0.1.0 --platform darwin-aarch64
//   --asset focusledger-darwin-aarch64 --signature-file path/to/file.sig
//   --out fragment-darwin-aarch64.json
import fs from "node:fs";
import process from "node:process";

function parseArgs(argv) {
  const args = {};
  for (let i = 0; i < argv.length; i += 1) {
    const key = argv[i];
    if (!key.startsWith("--")) continue;
    args[key.slice(2)] = argv[i + 1];
    i += 1;
  }
  return args;
}

const args = parseArgs(process.argv.slice(2));
for (const required of ["version", "platform", "asset", "signature-file", "out"]) {
  if (!args[required]) {
    console.error(`missing --${required}`);
    process.exit(2);
  }
}
const repo = process.env.GITHUB_REPOSITORY;
if (!repo) {
  console.error("GITHUB_REPOSITORY is not set");
  process.exit(2);
}
const signature = fs.readFileSync(args["signature-file"], "utf8").trim();
if (!signature) {
  console.error("signature file is empty");
  process.exit(1);
}
const version = args.version.replace(/^v/, "");
const url = `https://github.com/${repo}/releases/download/v${version}/${args.asset}`;
const fragment = {
  version,
  notes: process.env.RELEASE_NOTES ?? `FocusLedger ${version}`,
  pub_date: new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
  platforms: {
    [args.platform]: { signature, url },
  },
};
fs.writeFileSync(args.out, `${JSON.stringify(fragment, null, 2)}\n`);
console.log(`wrote ${args.out} for ${args.platform}`);
