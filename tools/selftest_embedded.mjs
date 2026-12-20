// selftest_embedded.mjs - puts check_embedded.mjs to the proof where it must
// pass and where it must fail, against fake target directories laid out from
// the real release exe and the real compressed blobs.
//
//   cargo build --release -p zsm-gui
//   node tools/selftest_embedded.mjs [repoDir]
//
// A check that lets a stale build through is worse than no check, and a plain
// run in CI cannot tell that apart from a healthy one - it is green either
// way. So this feeds the check eight situations with a known outcome: both
// layouts Cargo has used for the build directory, a stale run beside the
// current one, a missing folder, and four ways for the working tree to have
// moved on since the build. The fakes go to <temp dir>\zsm-selftest-embedded
// and are removed afterwards. Exits 1 when a case does not behave as expected.
import { appendFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { brotliCompressSync, brotliDecompressSync, constants } from "node:zlib";

const repo = process.argv[2]
  ? resolve(process.argv[2])
  : join(dirname(fileURLToPath(import.meta.url)), "..");
const script = join(repo, "tools", "check_embedded.mjs");
const uiFiles = ["index.html", "app.js", "i18n.js", "styles.css"];
const work = join(tmpdir(), "zsm-selftest-embedded");
if (join(work, "..") === work) throw new Error(`refusing to clean ${work}`);
rmSync(work, { recursive: true, force: true });

// ---------- the real exe and the blobs built from the current ui/ ----------
// the real build has to pass before the fakes mean anything
const real = spawnSync(process.execPath, [script, repo], { encoding: "utf8" });
if (real.status !== 0) {
  console.error(`the real build does not pass the check, so there is nothing to compare the fakes with:\n${(real.stdout + real.stderr).trimEnd()}`);
  process.exit(2);
}
const exe = readFileSync(join(repo, "target", "release", "zsm-gui.exe"));
const wanted = new Map(uiFiles.map((name) => [name, readFileSync(join(repo, "ui", name))]));

// the build-script outputs of the app crate, wherever Cargo keeps them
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
const buildRoot = join(repo, "target", "release", "build");
const appDirs = existsSync(buildRoot)
  ? readdirSync(buildRoot).filter((name) => name === "zsm-gui" || name.startsWith("zsm-gui-"))
  : [];
let blobs = null;
search: for (const name of appDirs) {
  for (const dir of assetDirs(join(buildRoot, name), 3)) {
    const here = new Map();
    for (const file of readdirSync(dir)) {
      const data = readFileSync(join(dir, file));
      for (const [ui, bytes] of wanted) {
        if (here.has(ui)) continue;
        try {
          if (brotliDecompressSync(data).equals(bytes)) here.set(ui, data);
        } catch {
          // not a brotli blob
        }
      }
    }
    if (here.size === uiFiles.length) {
      blobs = here;
      break search;
    }
  }
}
if (!blobs) {
  console.error(`no build-script output under ${relative(repo, buildRoot)} holds the blobs of the current ui/ - run: cargo build --release -p zsm-gui`);
  process.exit(2);
}

// ---------- the fakes ----------
const OLD = join("zsm-gui-84d00dd92daa1716", "out"); // Cargo up to 1.99
const NEW = join("zsm-gui", "0f6d6ffecac0408e", "out"); // Cargo 1.100
const staleRun = (root) => {
  const assets = join(root, "target", "release", "build", OLD, "tauri-codegen-assets");
  mkdirSync(assets, { recursive: true });
  for (const file of uiFiles) {
    const older = Buffer.concat([readFileSync(join(root, "ui", file)), Buffer.from("\n// as built last week\n")]);
    writeFileSync(join(assets, `${file}.blob`), brotliCompressSync(older, { params: { [constants.BROTLI_PARAM_QUALITY]: 9 } }));
  }
  // newer than the current run, so "take the newest" would be the wrong answer
  const later = new Date(Date.now() + 60_000);
  utimesSync(assets, later, later);
};
const noFolder = (root) => mkdirSync(join(root, "target", "release", "build", NEW), { recursive: true });
const uiEdited = (root) => appendFileSync(join(root, "ui", "i18n.js"), "\n// one more line\n");
const lineEndingsChanged = (root) => {
  // whichever way round the build saw them, the other one afterwards
  for (const file of uiFiles) {
    const path = join(root, "ui", file);
    const text = readFileSync(path, "utf8");
    writeFileSync(path, text.includes("\r\n") ? text.replace(/\r\n/g, "\n") : text.replace(/\r?\n/g, "\r\n"));
  }
};
const exeOlderThanUi = (root) => {
  // the blob of app.js is no longer in the exe, as after the file changed and nothing was rebuilt
  const blob = blobs.get("app.js");
  const at = exe.indexOf(blob);
  const older = Buffer.from(exe);
  older[at + blob.length - 1] ^= 0xff;
  writeFileSync(join(root, "target", "release", "zsm-gui.exe"), older);
};
const changelogEdited = (root) => appendFileSync(join(root, "CHANGELOG.md"), "\n- newer than the build\n");

function fake(name, layout, tweak) {
  const root = join(work, name);
  for (const file of uiFiles) {
    mkdirSync(join(root, "ui"), { recursive: true });
    writeFileSync(join(root, "ui", file), readFileSync(join(repo, "ui", file)));
  }
  writeFileSync(join(root, "CHANGELOG.md"), readFileSync(join(repo, "CHANGELOG.md")));
  mkdirSync(join(root, "target", "release"), { recursive: true });
  writeFileSync(join(root, "target", "release", "zsm-gui.exe"), exe);
  for (const dir of { old: [OLD], new: [NEW], both: [OLD, NEW], none: [] }[layout]) {
    const assets = join(root, "target", "release", "build", dir, "tauri-codegen-assets");
    mkdirSync(assets, { recursive: true });
    for (const file of uiFiles) writeFileSync(join(assets, `${file}.blob`), blobs.get(file));
  }
  if (tweak) tweak(root);
  return root;
}

// ---------- the cases ----------
let total = 0;
let failed = 0;
function expect(label, root, passes, ...words) {
  const { status, stdout, stderr } = spawnSync(process.execPath, [script, root], { encoding: "utf8" });
  const text = stdout + stderr;
  const ok = (status === 0) === passes && words.every((word) => text.includes(word));
  total++;
  if (!ok) failed++;
  console.log(`${ok ? "PASS" : "FAIL"} ${label}`);
  if (!ok) console.log(text.trimEnd().split("\n").map((line) => `     | ${line}`).join("\n"));
}

const PASSES = "RESULT: zsm-gui.exe carries the current ui/ and CHANGELOG.md";
try {
  expect("old layout (Cargo up to 1.99)", fake("old", "old"), true, PASSES);
  expect("new layout (Cargo 1.100)", fake("new", "new"), true, PASSES);
  expect("a stale run beside the current one", fake("stale-run", "both", staleRun), true, PASSES, join("zsm-gui", "0f6d6ffecac0408e"));
  expect("no folder at all", fake("no-folder", "none", noFolder), false, "PROBLEM no tauri-codegen-assets folder under", "zsm-gui: 0f6d6ffecac0408e");
  expect("ui edited after the build", fake("ui-edited", "new", uiEdited), false, "PROBLEM no build-script output matches ui/", "first difference at byte", "ok   CHANGELOG.md");
  expect("line endings changed after the build", fake("line-endings", "old", lineEndingsChanged), false, "differs only in line endings");
  expect("exe older than ui", fake("exe-older", "new", exeOlderThanUi), false, "app.js: the compressed blob built from the current file is not in zsm-gui.exe (stale exe)", "ok   index.html");
  expect("CHANGELOG edited after the build", fake("changelog-edited", "old", changelogEdited), false, "PROBLEM CHANGELOG.md: the current file is not in zsm-gui.exe (stale exe)");
} finally {
  rmSync(work, { recursive: true, force: true });
}
console.log(`RESULT: ${total - failed}/${total} cases behaved as expected`);
process.exit(failed ? 1 : 0);
