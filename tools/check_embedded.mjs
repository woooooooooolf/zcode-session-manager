// check_embedded.mjs - proves that target/release/zsm-gui.exe carries the
// frontend and changelog that are in the working tree right now.
//
//   cargo build --release -p zsm-gui
//   node tools/check_embedded.mjs [repoDir]
//
// Tauri embeds ui/ at compile time, brotli-compressed, so a plain grep on the
// exe finds neither the old nor the new text. The compressed blobs it built
// are kept under target/release/build/zsm-gui-*/out/tauri-codegen-assets/ (one
// directory per build-script run; older ones stay behind). For each ui file
// this finds the blob that decompresses to exactly that file, then checks that
// the exe contains that very blob and that the bytes at that place decompress
// back to the same content. Exits 1 when the exe predates ui/ or CHANGELOG.md.
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { brotliDecompressSync } from "node:zlib";

const repo = process.argv[2]
  ? resolve(process.argv[2])
  : join(dirname(fileURLToPath(import.meta.url)), "..");
const exePath = join(repo, "target", "release", "zsm-gui.exe");
const assetsRoot = join(repo, "target", "release", "build");
if (!existsSync(exePath)) {
  console.error(`no ${exePath} - run: cargo build --release -p zsm-gui`);
  process.exit(2);
}

const uiFiles = ["index.html", "app.js", "i18n.js", "styles.css"];
const content = new Map(uiFiles.map((name) => [name, readFileSync(join(repo, "ui", name))]));
const exe = readFileSync(exePath);

// the build-script outputs, newest first
const runs = existsSync(assetsRoot)
  ? readdirSync(assetsRoot)
      .filter((name) => name.startsWith("zsm-gui-"))
      .map((name) => join(assetsRoot, name, "out", "tauri-codegen-assets"))
      .filter((dir) => existsSync(dir))
      .sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs)
  : [];

// the newest run whose blobs are exactly the files in ui/
let embedded = null;
for (const dir of runs) {
  const blobs = readdirSync(dir)
    .map((name) => readFileSync(join(dir, name)))
    .map((data) => {
      try {
        return { data, plain: brotliDecompressSync(data) };
      } catch {
        return null; // not a brotli blob
      }
    })
    .filter(Boolean);
  const found = new Map();
  for (const [name, bytes] of content) {
    const blob = blobs.find((b) => b.plain.equals(bytes));
    if (blob) found.set(name, blob.data);
  }
  if (found.size === uiFiles.length) {
    embedded = { dir, found };
    break;
  }
}

const problems = [];
if (!embedded) {
  problems.push("no build-script output matches ui/ - the release exe predates the current frontend; run: cargo build --release -p zsm-gui");
} else {
  for (const name of uiFiles) {
    const blob = embedded.found.get(name);
    const at = exe.indexOf(blob);
    if (at < 0) {
      problems.push(`${name}: the compressed blob built from the current file is not in zsm-gui.exe (stale exe)`);
      continue;
    }
    if (!brotliDecompressSync(exe.subarray(at, at + blob.length)).equals(content.get(name))) {
      problems.push(`${name}: the bytes found in zsm-gui.exe do not decompress to the current file`);
      continue;
    }
    console.log(`ok   ${name}: in the exe (${blob.length.toLocaleString("en-US")} B compressed -> ${content.get(name).length.toLocaleString("en-US")} B)`);
  }
}

// CHANGELOG.md is compiled in with include_str!, as plain UTF-8
const changelog = readFileSync(join(repo, "CHANGELOG.md"));
if (exe.includes(changelog)) {
  console.log(`ok   CHANGELOG.md: in the exe (${changelog.length.toLocaleString("en-US")} B)`);
} else {
  problems.push("CHANGELOG.md: the current file is not in zsm-gui.exe (stale exe)");
}

for (const problem of problems) console.log(`PROBLEM ${problem}`);
console.log(
  problems.length
    ? `RESULT: ${problems.length} problem(s)`
    : `RESULT: zsm-gui.exe carries the current ui/ and CHANGELOG.md (build-script run ${embedded.dir.split(/[\\/]/).slice(-3, -2)[0]})`,
);
process.exit(problems.length ? 1 : 0);
