// check_embedded.mjs - proves that target/release/zsm-gui.exe carries the
// frontend and changelog that are in the working tree right now.
//
//   cargo build --release -p zsm-gui
//   node tools/check_embedded.mjs [repoDir]
//
// Tauri embeds ui/ at compile time, brotli-compressed, so a plain grep on the
// exe finds neither the old nor the new text. The compressed blobs it built
// are kept in a tauri-codegen-assets folder inside the app crate's build-script
// output under target/release/build/ (one folder per build-script run; older
// ones stay behind). For each ui file this finds the blob that decompresses to
// exactly that file, then checks that the exe contains that very blob and that
// the bytes at that place decompress back to the same content. Exits 1 when the
// exe predates ui/ or CHANGELOG.md, and says what it saw instead.
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { brotliDecompressSync } from "node:zlib";

const repo = process.argv[2]
  ? resolve(process.argv[2])
  : join(dirname(fileURLToPath(import.meta.url)), "..");
const exePath = join(repo, "target", "release", "zsm-gui.exe");
const buildRoot = join(repo, "target", "release", "build");
const isAppDir = (name) => name === "zsm-gui" || name.startsWith("zsm-gui-");
if (!existsSync(exePath)) {
  console.error(`no ${exePath} - run: cargo build --release -p zsm-gui`);
  process.exit(2);
}

const uiFiles = ["index.html", "app.js", "i18n.js", "styles.css"];
const content = new Map(uiFiles.map((name) => [name, readFileSync(join(repo, "ui", name))]));
const exe = readFileSync(exePath);
const size = (bytes) => `${bytes.length.toLocaleString("en-US")} B`;

// ---------- the build-script outputs, newest first ----------
// The folder lives in the app crate's build-script output, and Cargo has named
// that output two ways: build/zsm-gui-<hash>/out up to Cargo 1.99, and
// build/zsm-gui/<hash>/out since 1.100. Look for the folder, not for a path.
function assetDirs(dir, depth) {
  if (!existsSync(dir)) return [];
  const found = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const full = join(dir, entry.name);
    if (entry.name === "tauri-codegen-assets") found.push(full);
    else if (depth > 1) found.push(...assetDirs(full, depth - 1));
  }
  return found;
}
const runs = existsSync(buildRoot)
  ? readdirSync(buildRoot)
      .filter(isAppDir)
      .flatMap((name) => assetDirs(join(buildRoot, name), 3))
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
  problems.push(
    runs.length
      ? "no build-script output matches ui/ - the release exe predates the current frontend; run: cargo build --release -p zsm-gui"
      : `no tauri-codegen-assets folder under ${relative(repo, buildRoot)} - the app was not built into this target directory; run: cargo build --release -p zsm-gui`,
  );
  console.log(`  build-script outputs with a tauri-codegen-assets folder: ${runs.length}`);
  if (!runs.length && existsSync(buildRoot)) {
    const appDirs = readdirSync(buildRoot).filter(isAppDir);
    console.log(`  app crate entries under ${relative(repo, buildRoot)}: ${appDirs.join(", ") || "none"}`);
    for (const name of appDirs.slice(0, 4)) {
      const entries = readdirSync(join(buildRoot, name));
      console.log(`    ${name}: ${entries.slice(0, 6).join(", ")}${entries.length > 6 ? ", ..." : ""}`);
    }
  }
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
    : `RESULT: zsm-gui.exe carries the current ui/ and CHANGELOG.md (blobs from ${relative(repo, dirname(embedded.dir))})`,
);
process.exit(problems.length ? 1 : 0);
