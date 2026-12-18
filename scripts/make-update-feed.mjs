// Writes latest.json, the update feed the installed app reads through
// tauri-plugin-updater (endpoint in src-tauri/tauri.conf.json):
//   https://github.com/<repo>/releases/latest/download/latest.json
//
// Run by the release job after `tauri build` has produced the signed MSI.
// Inputs come from the GitHub Actions environment:
//   GITHUB_REPOSITORY  owner/name, used to build the download URL
//   GITHUB_REF_NAME    the tag, e.g. v0.2.0
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const repo = process.env.GITHUB_REPOSITORY;
const tag = process.env.GITHUB_REF_NAME;
if (!repo || !tag) {
  throw new Error("GITHUB_REPOSITORY and GITHUB_REF_NAME must be set");
}
const version = tag.replace(/^v/, "");

const dir = join("src-tauri", "target", "release", "bundle", "msi");
const installers = readdirSync(dir).filter((f) => f.endsWith(".msi"));
if (installers.length !== 1) {
  throw new Error(`expected exactly one .msi in ${dir}, found: ${installers.join(", ") || "none"}`);
}
const msi = installers[0];
if (!msi.includes(version)) {
  throw new Error(`installer ${msi} does not carry version ${version}; was the version set from the tag?`);
}

// The signature file only exists when the build ran with the signing key.
const signature = readFileSync(join(dir, `${msi}.sig`), "utf8").trim();
if (!signature) {
  throw new Error(`${msi}.sig is empty`);
}

const feed = {
  version,
  notes: `See https://github.com/${repo}/releases/tag/${tag}`,
  pub_date: new Date().toISOString(),
  platforms: {
    "windows-x86_64": {
      signature,
      url: `https://github.com/${repo}/releases/download/${tag}/${encodeURIComponent(msi)}`,
    },
  },
};

const out = join(dir, "latest.json");
writeFileSync(out, JSON.stringify(feed, null, 2) + "\n");
console.log(`wrote ${out} for ${msi}`);
