// Merge platform fragments into the single latest.json published with a
// GitHub Release. Usage: node merge-updater-manifest.mjs <fragments-dir> <out-file>
import fs from "node:fs";
import path from "node:path";
import process from "node:process";

const [dir, outFile] = process.argv.slice(2);
if (!dir || !outFile) {
  console.error("usage: merge-updater-manifest.mjs <fragments-dir> <out-file>");
  process.exit(2);
}
const fragments = [];
function walk(current) {
  for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
    const full = path.join(current, entry.name);
    if (entry.isDirectory()) {
      walk(full);
    } else if (entry.name.startsWith("fragment-") && entry.name.endsWith(".json")) {
      fragments.push(full);
    }
  }
}
walk(dir);
if (fragments.length === 0) {
  console.error("no updater fragments found");
  process.exit(1);
}
let manifest = null;
for (const file of fragments) {
  const fragment = JSON.parse(fs.readFileSync(file, "utf8"));
  if (!manifest) {
    manifest = {
      version: fragment.version,
      notes: fragment.notes,
      pub_date: fragment.pub_date,
      platforms: {},
    };
  } else if (manifest.version !== fragment.version) {
    console.error(`fragment version mismatch in ${file}`);
    process.exit(1);
  }
  for (const [platform, target] of Object.entries(fragment.platforms ?? {})) {
    if (!target.signature || !target.url) {
      console.error(`incomplete platform entry '${platform}' in ${file}`);
      process.exit(1);
    }
    manifest.platforms[platform] = target;
  }
}
const required = ["darwin-aarch64", "darwin-x86_64", "windows-x86_64"];
for (const platform of required) {
  if (!manifest.platforms[platform]) {
    console.error(`missing updater artifact for platform '${platform}'`);
    process.exit(1);
  }
}
fs.writeFileSync(outFile, `${JSON.stringify(manifest, null, 2)}\n`);
console.log(`wrote ${outFile} with platforms: ${Object.keys(manifest.platforms).join(", ")}`);
