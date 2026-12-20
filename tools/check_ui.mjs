// check_ui.mjs - static consistency of the frontend. No dependencies.
//
//   node tools/check_ui.mjs [uiDir]
//
// Exits 1 when something is inconsistent:
//   - an element id a script looks up is missing from index.html, or is there twice
//   - a translation key a script or index.html uses is missing from zh or en
//   - zh and en do not define the same keys, or their {placeholders} differ
//   - a script does not parse
//
// Keys built at run time (`theme.${value}`, `cat.${cat}`) cannot be followed
// here; the "defined but never referenced by name" list at the end is where
// to look when one of those goes stale.
import { readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const ui = process.argv[2]
  ? resolve(process.argv[2])
  : join(dirname(fileURLToPath(import.meta.url)), "..", "ui");
const read = (name) => readFileSync(join(ui, name), "utf8");

const problems = [];
const html = read("index.html");
const sources = { "app.js": read("app.js"), "i18n.js": read("i18n.js") };
const every = Object.values(sources).join("\n");

// ---------- scripts parse ----------
for (const [name, source] of Object.entries(sources)) {
  try {
    new vm.Script(source, { filename: name });
  } catch (e) {
    problems.push(`${name} does not parse: ${e.message}`);
  }
}

// ---------- translation dictionaries ----------
// i18n.js only declares its dictionaries and helpers at top level, so it loads
// as it is; a stub document keeps the helpers defensible without a DOM.
const context = { document: { documentElement: {} }, navigator: {} };
vm.createContext(context);
let I18N = { zh: {}, en: {} };
try {
  vm.runInContext(sources["i18n.js"], context, { filename: "i18n.js" });
  I18N = JSON.parse(vm.runInContext("JSON.stringify(I18N)", context));
} catch (e) {
  problems.push(`i18n.js does not load: ${e.message}`);
}
const { zh, en } = I18N;
const placeholders = (text) => [...String(text).matchAll(/\{([A-Za-z_]\w*)\}/g)].map((m) => m[1]).sort().join(",");

const zhKeys = Object.keys(zh);
const enKeys = Object.keys(en);
for (const key of zhKeys.filter((k) => !(k in en))) problems.push(`key only in zh: ${key}`);
for (const key of enKeys.filter((k) => !(k in zh))) problems.push(`key only in en: ${key}`);
for (const key of zhKeys.filter((k) => k in en)) {
  if (placeholders(zh[key]) !== placeholders(en[key])) {
    problems.push(`placeholders differ for ${key}: zh {${placeholders(zh[key])}} / en {${placeholders(en[key])}}`);
  }
}

// ---------- keys in use ----------
// every dotted lowercase string literal in app.js: t("a.b"), chip("badge-x", "chip.b").
// A selector such as "th.sortable" looks the same, so tag names are skipped.
const TAGS = new Set(["a", "button", "details", "div", "input", "label", "li", "option", "p", "pre", "select", "span", "summary", "td", "th", "tr", "ul"]);
const usedKeys = new Set();
for (const [, key] of sources["app.js"].matchAll(/"([a-z][a-zA-Z0-9]*(?:\.[a-zA-Z][a-zA-Z0-9_]*)+)"/g)) {
  if (!TAGS.has(key.split(".")[0])) usedKeys.add(key);
}
// data-i18n, data-i18n-ph, data-i18n-title
for (const [, key] of html.matchAll(/\bdata-i18n(?:-[a-z]+)?="([^"]+)"/g)) usedKeys.add(key);
const missingKeys = [...usedKeys].filter((key) => !(key in zh) || !(key in en));
for (const key of missingKeys) {
  problems.push(`key used but not defined in ${!(key in zh) && !(key in en) ? "zh or en" : !(key in zh) ? "zh" : "en"}: ${key}`);
}

// ---------- element ids ----------
const ids = [...html.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]);
for (const id of new Set(ids.filter((id, i) => ids.indexOf(id) !== i))) {
  problems.push(`id appears more than once in index.html: ${id}`);
}
// ids the scripts create themselves (themeMenu) exist too
const created = [...every.matchAll(/\.id\s*=\s*"([^"]+)"/g)].map((m) => m[1]);
const known = new Set([...ids, ...created]);
const usedIds = new Set([
  ...every.matchAll(/\$\(\s*"([^"]+)"\s*\)/g),
  ...every.matchAll(/getElementById\(\s*"([^"]+)"\s*\)/g),
].map((m) => m[1]));
for (const id of usedIds) {
  if (!known.has(id)) problems.push(`id used by a script but not in index.html: ${id}`);
}

// ---------- report ----------
console.log(`ids in index.html: ${ids.length}; distinct ids used by the scripts: ${usedIds.size}`);
console.log(`translation keys in index.html: ${[...html.matchAll(/\bdata-i18n/g)].length}; keys named in the scripts: ${usedKeys.size}`);
console.log(`dictionary sizes: zh=${zhKeys.length} en=${enKeys.length}`);
const unreferenced = zhKeys.filter((key) => !usedKeys.has(key));
console.log(`defined but never referenced by name (${unreferenced.length}): ${unreferenced.join(", ")}`);
for (const problem of problems) console.log(`PROBLEM ${problem}`);
console.log(problems.length ? `RESULT: ${problems.length} problem(s)` : "RESULT: no consistency problems");
process.exit(problems.length ? 1 : 0);
