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
// back to the same content. Exits 1 when the exe predates ui/ or CHANGELOG.md,
// and says what it saw instead.
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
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
const size = (bytes) => `${bytes.length.toLocaleString("en-US")} B`;

// ---------- the build-script outputs, newest first ----------
const runs = existsSync(assetsRoot)
  ? readdirSync(assetsRoot)
      .filter((name) => name.startsWith("zsm-gui-"))
      .map((name) => join(assetsRoot, name, "out", "tauri-codegen-assets"))
      .filter((dir) => existsSync(dir))
      .sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs)
  : [];

// every run's blobs, and which ui files each run carries verbatim
const seen = [];
let embedded = null;
for (const dir of runs) {
  const blobs = [];
  let unreadable = 0;
  for (const name of readdirSync(dir)) {
    const data = readFileSync(join(dir, name));
    try {
      blobs.push({ data, plain: brotliDecompressSync(data) });
    } catch {
      unreadable++; // not a brotli blob
    }
  }
  const found = new Map();
  for (const [name, bytes] of content) {
    const blob = blobs.find((b) => b.plain.equals(bytes));
    if (blob) found.set(name, blob.data);
  }
  seen.push({ dir, blobs, unreadable, found });
  if (found.size === uiFiles.length && !embedded) embedded = { dir, found };
}

const problems = [];
if (embedded) {
  for (const name of uiFiles) {
    const blob = embedded.found.get(name);
    const at = exe.indexOf(blob);
    if (at < 0) {
      problems.push(`${name}: the compressed blob built from the current file is not in zsm-gui.exe (stale exe)`);
    } else if (!brotliDecompressSync(exe.subarray(at, at + blob.length)).equals(content.get(name))) {
      problems.push(`${name}: the bytes found in zsm-gui.exe do not decompress to the current file`);
    } else {
      console.log(`ok   ${name}: in the exe (${size(blob)} compressed -> ${size(content.get(name))})`);
    }
  }
} else {
  problems.push("no build-script output matches ui/ - the release exe predates the current frontend; run: cargo build --release -p zsm-gui");
  console.log(`  build-script runs with an assets folder: ${runs.length}`);
  for (const { dir, blobs, unreadable, found } of seen.slice(0, 3)) {
    console.log(`  ${relative(repo, dir)}: ${blobs.length} blob(s), ${unreadable} not decompressable, ${found.size} of ${uiFiles.length} ui files matched verbatim`);
  }
  // how far the closest blob is from each file: "only line endings" and "no
  // blob of that size at all" point at very different causes
  const lines = (bytes) => bytes.toString("latin1").replace(/\r\n/g, "\n");
  for (const name of uiFiles) {
    const bytes = content.get(name);
    let closest = null;
    for (const run of seen) {
      for (const blob of run.blobs) {
        const distance = Math.abs(blob.plain.length - bytes.length);
        if (!closest || distance < closest.distance) closest = { distance, blob };
      }
    }
    if (!closest) continue;
    let how;
    if (lines(closest.blob.plain) === lines(bytes)) {
      how = "differs only in line endings";
    } else {
      let at = 0;
      while (at < bytes.length && closest.blob.plain[at] === bytes[at]) at++;
      how = `first difference at byte ${at.toLocaleString("en-US")}`;
    }
    console.log(`  ${name} (${size(bytes)}): closest blob is ${size(closest.blob.plain)}, ${how}`);
  }
}

// CHANGELOG.md is compiled in with include_str!, as plain UTF-8
const changelog = readFileSync(join(repo, "CHANGELOG.md"));
if (exe.includes(changelog)) {
  console.log(`ok   CHANGELOG.md: in the exe (${size(changelog)})`);
} else {
  problems.push("CHANGELOG.md: the current file is not in zsm-gui.exe (stale exe)");
}

for (const problem of problems) console.log(`PROBLEM ${problem}`);
console.log(
  problems.length
    ? `RESULT: ${problems.length} problem(s)`
    : `RESULT: zsm-gui.exe carries the current ui/ and CHANGELOG.md (build-script run ${relative(repo, embedded.dir).split(/[\\/]/)[2]})`,
);
process.exit(problems.length ? 1 : 0);
