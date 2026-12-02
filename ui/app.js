/* ZCode Session Manager — frontend logic. All dynamic content is inserted
   via textContent (never innerHTML) so session data cannot inject markup. */

const $ = (id) => document.getElementById(id);

// surface unexpected JS errors visibly instead of a silently broken UI
window.addEventListener("error", (e) => {
  const t = document.getElementById("toast");
  if (t) {
    t.textContent = `JS Error: ${e.message}\n${e.filename}:${e.lineno}:${e.colno}`;
    t.hidden = false;
  }
});
window.addEventListener("unhandledrejection", (e) => {
  const t = document.getElementById("toast");
  if (t) {
    t.textContent = `Promise Error: ${e.reason && e.reason.message ? e.reason.message : e.reason}`;
    t.hidden = false;
  }
});

let STATE = null; // app_state payload (settings, compat, integrity, zcode_running)
let SESSIONS = [];
let SKIPPED_ROWS = []; // unparseable session rows reported by list_sessions
let SELECTED = new Set();
let BUSY = false; // a deletion is in flight: buttons greyed, no refresh, no second run
let LAST_RESULT = null; // backup dir of the last delete, for "open folder"
let SCAN_ERROR = null;
let FILTER = new Set(); // categories: active/archived/deleted/pinned/child/ghost (empty = all)
let SORT = { key: "updated", dir: "desc" };
const DEFAULT_DIR = { title: "asc", project: "asc", updated: "desc", messages: "desc", size: "desc" };

const GITHUB_URL = "https://github.com/woooooooooolf/zcode-session-manager";

// ---------- invoke helpers ----------

function invoke(cmd, args) {
  if (!window.__TAURI__ || !window.__TAURI__.core) {
    return Promise.reject({ code: "no_backend", message: "Tauri backend not available" });
  }
  return window.__TAURI__.core.invoke(cmd, args);
}

function errText(e) {
  const code = typeof e === "object" && e && e.code ? e.code : "other";
  const known = [
    "zcode_running", "limited_mode", "compat", "corruption", "invalid_dir", "db_not_found",
    "detect_failed", "io", "sqlite", "json", "other", "no_dir", "no_backend", "backups_dir",
  ];
  const key = known.includes(code) ? `err.${code}` : "err.other";
  const detail = typeof e === "object" && e && e.message ? e.message : String(e);
  const problems = typeof e === "object" && e && Array.isArray(e.problems) && e.problems.length
    ? "\n" + e.problems.join("\n")
    : "";
  return `${t(key)}${problems}\n${detail}`;
}

// ---------- formatting ----------

function fmtBytes(n) {
  n = Number(n || 0);
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB"];
  let u = -1;
  do { n /= 1024; u++; } while (n >= 1024 && u < units.length - 1);
  return `${n.toFixed(1)} ${units[u]}`;
}

function fmtTime(ms) {
  if (!ms) return "-";
  return new Date(ms).toLocaleString();
}

function fmtDuration(minutes) {
  const m = Number(minutes) || 60;
  const sp = CURRENT_LANG === "zh" ? "" : " ";
  const singular = CURRENT_LANG === "en" ? ["unit.minute", "unit.hour", "unit.day"] : null;
  let value, key;
  if (m % 1440 === 0) {
    value = m / 1440;
    key = singular && value === 1 ? singular[2] : "unit.days";
  } else if (m % 60 === 0) {
    value = m / 60;
    key = singular && value === 1 ? singular[1] : "unit.hours";
  } else {
    value = m;
    key = singular && value === 1 ? singular[0] : "unit.minutes";
  }
  return `${value}${sp}${t(key)}`;
}

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined && text !== null) e.textContent = text;
  return e;
}

// ---------- boot ----------

let BOOT_PREFS = null; // settings read at boot, before the state arrives

document.addEventListener("DOMContentLoaded", async () => {
  // Theme and language come from a cheap settings read, so the first paint is
  // already right. app_state (requested by refresh() below) runs the compat
  // and integrity checks on both databases; waiting for it used to flash the
  // light theme and the English chrome on every launch - and it was requested
  // twice (once here, once by refresh()).
  try {
    BOOT_PREFS = await invoke("get_prefs");
  } catch (e) {
    BOOT_PREFS = null;
    console.error(e);
  }
  CURRENT_LANG = detectLang(BOOT_PREFS ? BOOT_PREFS.language : null);
  applyTheme(BOOT_PREFS ? BOOT_PREFS.theme : null);
  applyI18n();
  applyWindowTitle();
  $("langBtn").title = t("lang.label");
  renderAbout();
  renderHelp();
  renderFilterGroup();

  bindHeader();
  bindTabs();
  bindToolbar();
  bindSortHeaders();
  bindSettings();
  bindDialogs();
  startPolling();

  await refresh();
});

// ---------- popovers ----------

function closePopovers() {
  document.querySelectorAll(".menu").forEach((m) => (m.hidden = true));
}

function togglePopover(menu, anchor) {
  const wasHidden = menu.hidden;
  closePopovers();
  if (!wasHidden) return;
  menu.hidden = false;
  const r = anchor.getBoundingClientRect();
  menu.style.top = `${Math.round(r.bottom + 4)}px`;
  const width = Math.min(280, menu.offsetWidth || 220);
  menu.style.left = `${Math.max(8, Math.round(Math.min(r.left, window.innerWidth - width - 8)))}px`;
}

document.addEventListener("click", (e) => {
  if (e.target.closest(".menu") || e.target.closest("#themeBtn")) return;
  closePopovers();
});
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    closePopovers();
    hideToast();
  }
});

// the WebView2 default context menu has no use in this app
// the WebView2 default context menu has no use in this app - except in the
// text fields, where Paste is exactly what a copied path needs
document.addEventListener("contextmenu", (e) => {
  if (e.target.closest("input, textarea")) return;
  e.preventDefault();
});

function bindHeader() {
  // language: two options only, so the button simply toggles
  $("langBtn").addEventListener("click", () => switchLang(CURRENT_LANG === "zh" ? "en" : "zh"));

  const themeMenu = el("div", "menu");
  themeMenu.id = "themeMenu";
  themeMenu.hidden = true;
  document.body.appendChild(themeMenu);
  themeMenu.addEventListener("click", (e) => e.stopPropagation());
  $("themeBtn").addEventListener("click", (e) => {
    e.stopPropagation();
    renderThemeMenu(themeMenu);
    togglePopover(themeMenu, $("themeBtn"));
  });

  $("aboutBtn").addEventListener("click", () => $("aboutDlg").showModal());
}

function renderThemeMenu(menu) {
  menu.textContent = "";
  for (const value of ["light", "dark", "hc"]) {
    const item = el("button", "menu-item", "");
    const label = el("span", "", t(`theme.${value}`));
    item.appendChild(label);
    if (document.documentElement.dataset.theme === value) {
      item.appendChild(el("span", "menu-check", "✓"));
    }
    item.addEventListener("click", () => {
      document.documentElement.dataset.theme = value;
      invoke("set_prefs", { language: null, theme: value, idleMinutes: null, pollSeconds: null, backupsDir: null }).catch(() => {});
      closePopovers();
      renderThemeMenu(menu);
    });
    menu.appendChild(item);
  }
}

async function switchLang(lang) {
  CURRENT_LANG = lang;
  applyI18n();
  applyWindowTitle();
  renderAbout();
  renderHelp();
  renderFilterGroup();
  renderPollSel(); // its option labels are built from t(), not data-i18n
  renderTable();
  // dynamically generated chrome must follow the language too
  renderBanners();
  renderFooter();
  await invoke("set_prefs", { language: CURRENT_LANG, theme: null, idleMinutes: null, pollSeconds: null, backupsDir: null }).catch(() => {});
}

/// Keep the native window title in sync with the UI language.
function applyWindowTitle() {
  const title = t("app.windowTitle");
  document.title = title;
  invoke("set_window_title", { title }).catch(() => {});
}

// ---------- live ZCode state ----------

let pollTimer = null;

function startPolling() {
  clearInterval(pollTimer);
  // before the state has arrived the interval is only known from the boot read
  const secs =
    (STATE && STATE.settings && STATE.settings.pollSeconds) ||
    (BOOT_PREFS && BOOT_PREFS.pollSeconds) ||
    4;
  pollTimer = setInterval(async () => {
    if (!STATE) return;
    try {
      const running = await invoke("is_zcode_running");
      if (running !== STATE.zcodeRunning) {
        STATE.zcodeRunning = running;
        renderBanners();
        renderTable();
      }
    } catch {
      /* transient probe failure — keep previous state */
    }
  }, secs * 1000);
}

// ---------- tabs ----------

function bindTabs() {
  $("tab-sessions").addEventListener("click", () => switchTab("sessions"));
  $("tab-settings").addEventListener("click", () => switchTab("settings"));
  $("tab-help").addEventListener("click", () => switchTab("help"));
}

function switchTab(name) {
  $("view-sessions").hidden = name !== "sessions";
  $("view-settings").hidden = name !== "settings";
  $("view-help").hidden = name !== "help";
  ["sessions", "settings", "help"].forEach(
    (t) => $(`tab-${t}`).classList.toggle("active", t === name)
  );
}

// ---------- data refresh ----------

async function refresh() {
  SCAN_ERROR = null;
  showTableState("loading");
  try {
    const [state, listOut] = await Promise.all([
      invoke("app_state"),
      invoke("list_sessions"),
    ]);
    STATE = state;
    if (Array.isArray(listOut)) {
      SESSIONS = listOut;
      SKIPPED_ROWS = [];
    } else {
      SESSIONS = (listOut && listOut.sessions) || [];
      SKIPPED_ROWS = (listOut && listOut.skippedRows) || [];
    }
    SELECTED.clear();
    $("langBtn").title = t("lang.label");
    renderAll();
  } catch (e) {
    SCAN_ERROR = e;
    SESSIONS = [];
    SKIPPED_ROWS = [];
    // the selection refers to rows that are no longer on screen
    SELECTED.clear();
    $("errorStateMsg").textContent = `${t("err.scan")}\n${errText(e)}`;
    showTableState("error");
    renderBanners();
    renderFooter();
    updateSelInfo();
  }
}

function showTableState(which) {
  $("sessTable").hidden = which !== "ok";
  $("emptyState").hidden = which !== "empty";
  $("errorState").hidden = which !== "error";
}

// ---------- gating ----------

function coreOpsAllowed() {
  return !!(STATE && STATE.compat && STATE.compat.ok &&
    (STATE.integrity || []).every((d) => d.state === "ok"));
}

/// Limited mode while ZCode runs: archived-or-deleted + idle beyond the
/// threshold. The backend enforces this authoritatively (incl. automation
/// references).
function rowDeletable(s) {
  if (!coreOpsAllowed()) return false;
  // a delete is running: nothing starts a second one (see executeDelete)
  if (BUSY) return false;
  if (!STATE.zcodeRunning) return true;
  const idleMin = (STATE.settings && STATE.settings.idleMinutes) || 60;
  // freshnessMs is the newer of the content and index timestamps - the same
  // figure the backend judges on. updatedMs alone made ghosts (always 0) and
  // index-side updates look idle here while the backend refused them.
  const updated = s.freshnessMs || s.updatedMs || 0;
  return (!!s.archived || !!s.deleted) && Date.now() - updated >= idleMin * 60000;
}

function renderAll() {
  renderBanners();
  renderTable();
  renderFooter();
  renderSettings();
  renderAbout(); // the version comes from the state
}

// ---------- banners / footer ----------

function renderBanners() {
  const box = $("banners");
  box.textContent = "";
  const add = (cls, msg) => {
    const b = el("div", `banner ${cls}`, msg);
    box.appendChild(b);
  };
  if (!STATE) return;
  if (STATE.zcodeRunning) {
    add("warn", t("banner.limited", { n: fmtDuration((STATE.settings && STATE.settings.idleMinutes) || 60) }));
  }
  if (STATE.compat && !STATE.compat.ok) {
    const b = el("div", "banner error", t("banner.compat"));
    const ul = el("ul", "banner-detail");
    for (const p of STATE.compat.problems) ul.appendChild(el("li", "", p));
    b.appendChild(ul);
    box.appendChild(b);
  }
  // "unavailable" because the file is not there is not a failed integrity
  // check: saying "restore from the backup" for a missing database misleads
  for (const c of (STATE.integrity || []).filter(
    (d) => d.state === "unavailable" && /not found/i.test(d.detail)
  )) {
    add("error", t("banner.missing", { db: c.db }));
  }
  const corrupt = (STATE.integrity || []).filter(
    (d) => d.state !== "ok" && !(d.state === "unavailable" && /not found/i.test(d.detail))
  );
  if (corrupt.length) {
    const b = el("div", "banner error", t("banner.corrupt"));
    const ul = el("ul", "banner-detail");
    for (const c of corrupt) ul.appendChild(el("li", "", `${c.db}: ${c.state} ${c.detail}`.trim()));
    b.appendChild(ul);
    box.appendChild(b);
  }
  if (STATE.compat && STATE.compat.ok) {
    for (const w of STATE.compat.warnings || []) add("warn", w);
  }
  if (STATE.settings && STATE.settings.showSkippedRows && SKIPPED_ROWS.length) {
    const b = el("div", "banner warn", t("banner.skipped", { n: SKIPPED_ROWS.length }));
    const ul = el("ul", "banner-detail");
    for (const row of SKIPPED_ROWS) ul.appendChild(el("li", "", row));
    b.appendChild(ul);
    box.appendChild(b);
  }
}

function renderFooter() {
  $("footerPath").textContent = STATE && STATE.dbPath ? STATE.dbPath : "";
  $("footerCount").textContent = STATE
    ? SESSIONS.length === 1
      ? t("footer.session_one")
      : t("footer.sessions", { n: SESSIONS.length })
    : "";
}

// ---------- filter / sort ----------

function matchFilter(s) {
  if (!FILTER.size) return true; // nothing selected = show everything
  if (FILTER.has("active") && !s.archived && !s.deleted) return true;
  if (FILTER.has("archived") && s.archived) return true;
  if (FILTER.has("deleted") && s.deleted) return true;
  if (FILTER.has("pinned") && s.pinned) return true;
  if (FILTER.has("child") && s.parentId) return true;
  if (FILTER.has("ghost") && s.ghost) return true;
  return false;
}

/// Flat, always-visible filter group: six checkboxes + a clear button that
/// appears once anything is selected. Toggling re-renders immediately.
function renderFilterGroup() {
  const group = $("filterGroup");
  if (!group) return;
  group.textContent = "";
  group.appendChild(el("span", "filter-label", t("filter.label")));
  for (const cat of ["active", "archived", "deleted", "pinned", "child", "ghost"]) {
    const item = el("label", "filter-chip");
    const cb = document.createElement("input");
    cb.type = "checkbox";
    cb.checked = FILTER.has(cat);
    cb.addEventListener("change", () => {
      if (cb.checked) FILTER.add(cat);
      else FILTER.delete(cat);
      renderFilterGroup();
      renderTable();
    });
    item.appendChild(cb);
    item.appendChild(el("span", "", t(`cat.${cat}`)));
    group.appendChild(item);
  }
  if (FILTER.size) {
    const clear = el("button", "filter-clear", t("filter.clear"));
    clear.addEventListener("click", () => {
      FILTER.clear();
      renderFilterGroup();
      renderTable();
    });
    group.appendChild(clear);
  }
}

function sortKeyFn() {
  const key = SORT.key;
  return (s) => {
    switch (key) {
      case "title": return (s.title || "").toLowerCase();
      case "project": return (s.project || "").toLowerCase();
      case "messages": return s.messageCount === null || s.messageCount === undefined ? -1 : s.messageCount;
      case "size": return s.diskBytes;
      default: return s.updatedMs;
    }
  };
}

function bindSortHeaders() {
  document.querySelectorAll("th.sortable").forEach((th) => {
    th.addEventListener("click", () => {
      const k = th.dataset.sort;
      if (SORT.key === k) SORT.dir = SORT.dir === "asc" ? "desc" : "asc";
      else SORT = { key: k, dir: DEFAULT_DIR[k] || "desc" };
      updateSortHeaders();
      renderTable();
    });
  });
  updateSortHeaders();
}

function updateSortHeaders() {
  document.querySelectorAll("th.sortable").forEach((th) => {
    const arrow = th.querySelector(".arrow");
    if (!arrow) return;
    arrow.textContent = th.dataset.sort === SORT.key ? (SORT.dir === "asc" ? "▲" : "▼") : "";
  });
}

/// Filtered by search + categories, then ordered as a tree: children follow
/// their parent (indented); roots and siblings follow the active sort.
function visibleSessions() {
  const q = $("search").value.trim().toLowerCase();
  let rows = SESSIONS.slice();
  if (q) rows = rows.filter((s) => (s.title || "").toLowerCase().includes(q));
  rows = rows.filter(matchFilter);

  const byId = new Map(rows.map((r) => [r.id, r]));
  const kids = new Map();
  const roots = [];
  for (const r of rows) {
    const pid = r.parentId && byId.has(r.parentId) ? r.parentId : null;
    if (pid) {
      if (!kids.has(pid)) kids.set(pid, []);
      kids.get(pid).push(r);
    } else {
      roots.push(r);
    }
  }
  const key = sortKeyFn();
  const cmp = (a, b) => {
    const ka = key(a); const kb = key(b);
    const c = ka < kb ? -1 : ka > kb ? 1 : 0;
    return SORT.dir === "asc" ? c || a.id.localeCompare(b.id) : -c || a.id.localeCompare(b.id);
  };
  roots.sort(cmp);
  for (const arr of kids.values()) arr.sort(cmp);

  const out = [];
  const placed = new Set();
  const walk = (list, depth) => {
    for (const r of list) {
      if (placed.has(r.id)) continue;
      placed.add(r.id);
      r._depth = depth;
      out.push(r);
      const k = kids.get(r.id);
      if (k && k.length) walk(k, depth + 1);
    }
  };
  walk(roots, 0);
  // rows caught in a broken parent link (a cycle, or a parent pointing at
  // itself) are nobody's reachable child; they still have to be listed
  walk(rows.filter((r) => !placed.has(r.id)), 0);
  return out;
}

// ---------- table ----------

function renderTable() {
  if (SCAN_ERROR) {
    showTableState("error");
    return;
  }
  const rows = visibleSessions();
  const body = $("sessBody");
  body.textContent = "";
  showTableState(rows.length ? "ok" : "empty");

  const canDeleteAll = coreOpsAllowed();
  for (const s of rows) {
    const tr = el("tr");

    const tdCheck = el("td", "col-check");
    const cb = document.createElement("input");
    cb.type = "checkbox";
    cb.checked = SELECTED.has(s.id);
    cb.addEventListener("change", () => {
      if (cb.checked) SELECTED.add(s.id);
      else SELECTED.delete(s.id);
      updateSelInfo();
      updateCheckAll();
    });
    tdCheck.appendChild(cb);
    tr.appendChild(tdCheck);

    const tdTitle = el("td", "cell-title");
    tdTitle.style.paddingLeft = `${10 + (s._depth || 0) * 20}px`;
    if (s._depth > 0) tdTitle.appendChild(el("span", "tree-line", "└ "));
    tdTitle.appendChild(el("span", "title-text", s.ghost ? t("badge.ghost") : s.title || s.id));
    tdTitle.title = s.id;
    tr.appendChild(tdTitle);

    const tdFlags = el("td", "cell-flags");
    const chip = (cls, key) => {
      const tipKey = `badge.tip.${key.slice(5)}`; // chip.archived -> badge.tip.archived
      const tip = t(tipKey);
      const span = el("span", `badge ${cls}`, t(key));
      if (tip && tip !== tipKey) span.title = tip;
      tdFlags.appendChild(span);
    };
    if (s.ghost) chip("badge-ghost", "chip.ghost");
    if (s.archived) chip("badge-a", "chip.archived");
    if (s.deleted) chip("badge-d", "chip.deleted");
    if (s.pinned) chip("badge-p", "chip.pinned");
    if (s.parentId) chip("badge-c", "chip.child");
    if (!tdFlags.childNodes.length) tdFlags.appendChild(el("span", "muted", "—"));
    tr.appendChild(tdFlags);

    tr.appendChild(el("td", "cell-project", s.project || "-"));

    const ghostTime = s.ghost && !s.updatedMs;
    tr.appendChild(el("td", "", ghostTime ? "-" : fmtTime(s.updatedMs)));
    tr.appendChild(el("td", "num", s.messageCount === null || s.messageCount === undefined ? "-" : String(s.messageCount)));
    tr.appendChild(el("td", "num", fmtBytes(s.diskBytes)));

    const tdAct = el("td", "col-actions");
    const viewBtn = el("button", "btn-small", t("btn.view"));
    viewBtn.disabled = !!s.ghost;
    viewBtn.addEventListener("click", () => openDetail(s.id));
    tdAct.appendChild(viewBtn);
    const deletable = rowDeletable(s);
    const delBtn = el("button", "btn-small danger", t("btn.delete"));
    delBtn.disabled = !deletable;
    if (!deletable && coreOpsAllowed() && STATE.zcodeRunning) {
      delBtn.title = t("banner.limited", {
        n: fmtDuration((STATE.settings && STATE.settings.idleMinutes) || 60),
      });
    }
    delBtn.addEventListener("click", () => openDeleteDialog([s.id]));
    tdAct.appendChild(delBtn);
    tr.appendChild(tdAct);

    body.appendChild(tr);
  }
  updateCheckAll();
  updateSelInfo();
}

/// The header box speaks for the visible rows a click on it can act on. While
/// ZCode runs some rows are not deletable and never get selected, so "every
/// visible row is selected" never became true: the box snapped back unchecked
/// after selecting and the next click re-selected instead of clearing.
function updateCheckAll() {
  const selectable = visibleSessions().filter((s) => rowDeletable(s));
  const chosen = selectable.filter((s) => SELECTED.has(s.id)).length;
  const all = $("checkAll");
  all.checked = selectable.length > 0 && chosen === selectable.length;
  all.indeterminate = chosen > 0 && chosen < selectable.length;
  all.disabled = BUSY || selectable.length === 0;
}

function updateSelInfo() {
  const n = SELECTED.size;
  $("selInfo").textContent = BUSY ? t("del.running") : n ? t("sel.count", { n }) : "";
  $("deleteSelBtn").disabled = BUSY || n === 0 || !coreOpsAllowed();
}

function bindToolbar() {
  $("search").addEventListener("input", renderTable);
  // no reload from under a running deletion
  $("refreshBtn").addEventListener("click", () => {
    if (!BUSY) refresh();
  });
  $("checkAll").addEventListener("change", () => {
    if (BUSY) return;
    const rows = visibleSessions().filter((s) => rowDeletable(s));
    if ($("checkAll").checked) rows.forEach((s) => SELECTED.add(s.id));
    else rows.forEach((s) => SELECTED.delete(s.id));
    renderTable();
  });
  $("deleteSelBtn").addEventListener("click", () => {
    if (!BUSY) openDeleteDialog([...SELECTED]);
  });
}

// ---------- detail dialog ----------

let detailSeq = 0; // the latest "View" click is the one that gets to fill the dialog

async function openDetail(id) {
  // A slow answer for a session clicked earlier used to overwrite the one
  // opened after it (responses were applied in arrival order).
  const seq = ++detailSeq;
  let detail;
  try {
    detail = await invoke("session_detail", { id });
  } catch (e) {
    if (seq === detailSeq) toast(errText(e));
    return;
  }
  if (!detail || seq !== detailSeq) return;
  $("detailTitle").textContent = detail.title || detail.id;
  $("detailMeta").textContent = `${detail.id} · ${detail.directory || "-"} · ${fmtTime(detail.createdMs)}`;
  const body = $("detailBody");
  body.textContent = "";

  const visible = detail.messages.filter((m) => m.visible);
  if (!visible.length) {
    body.appendChild(el("p", "muted", t("detail.empty")));
  }
  for (const m of visible) {
    const block = el("div", `msg msg-${m.role || "other"}`);
    block.appendChild(
      el("div", "msg-role", m.role === "user" ? t("detail.user") : m.role === "assistant" ? t("detail.assistant") : m.role || "?")
    );
    let rendered = false;
    for (const p of m.parts) {
      // not an object (a bare JSON null, a string): nothing to render from it;
      // the generic fallback below shows it instead of throwing the dialog away
      if (!p || typeof p !== "object") continue;
      if (p.type === "text" && p.text) {
        block.appendChild(el("p", "msg-text", p.text));
        rendered = true;
      } else if (p.type === "reasoning" && p.text) {
        const d = el("details", "msg-reasoning");
        d.appendChild(el("summary", "", t("detail.thinking")));
        d.appendChild(el("div", "reasoning-text", p.text));
        block.appendChild(d);
        rendered = true;
      } else if (p.type === "tool") {
        const state = p.state || {};
        const input = state.input || {};
        const keys = ["url", "prompt", "command", "file_path", "pattern", "query", "skill", "to"];
        const summary = keys
          .filter((k) => typeof input[k] === "string" && input[k])
          .map((k) => `${k}=${input[k]}`)
          .join(" | ");
        const line = el("div", "msg-tool");
        line.appendChild(
          el("span", "tool-head", `[${t("detail.tool")}] ${p.tool || ""} ${state.status || ""} ${summary}`.trim())
        );
        let output = state.output;
        if (output !== undefined && output !== null) {
          if (typeof output !== "string") output = JSON.stringify(output, null, 1);
          const d = el("details", "tool-output");
          d.appendChild(el("summary", "", t("detail.output")));
          d.appendChild(el("div", "output-text", output));
          line.appendChild(d);
        }
        block.appendChild(line);
        rendered = true;
      }
    }
    if (!rendered && m.parts.length) {
      const d = el("details", "msg-other");
      d.appendChild(el("summary", "", t("detail.more")));
      d.appendChild(el("pre", "", JSON.stringify(m.parts, null, 1)));
      block.appendChild(d);
    }
    body.appendChild(block);
  }
  $("detailDlg").showModal();
}

// ---------- delete flow ----------

async function openDeleteDialog(ids) {
  if (BUSY) return;
  if (!coreOpsAllowed()) {
    // the same reason the banner gives. coreOpsAllowed() never depends on
    // ZCode running, so this used to blame limited mode for a schema or
    // integrity problem - with a hard-coded 1 hour.
    const broken = (STATE.integrity || []).some((d) => d.state !== "ok");
    toast(!STATE ? t("err.no_backend") : broken ? t("banner.corrupt") : t("banner.compat"));
    return;
  }
  $("confirmTitle").textContent = t("del.title");
  let plan;
  try {
    plan = await invoke("delete_plan", { ids });
  } catch (e) {
    toast(errText(e));
    return;
  }
  const body = $("confirmBody");
  body.textContent = "";

  body.appendChild(el("p", "", t("del.intro")));

  const nRoots = plan.roots.length;
  const nChildren = plan.allIds.length - nRoots;
  const nGhosts = plan.metas.filter((m) => m.ghost).length;
  body.appendChild(
    el("p", "strong", t("del.sessions", { n: nRoots, c: Math.max(0, nChildren), g: nGhosts }))
  );

  const list = el("ul", "plan-list");
  for (const m of plan.metas) {
    const li = el("li", "", `${m.archived ? "[A] " : ""}${m.deleted ? "[D] " : ""}${m.ghost ? t("badge.ghost") : m.title || m.id}`);
    li.appendChild(el("span", "muted small", ` ${m.id}`));
    list.appendChild(li);
  }
  body.appendChild(list);

  const rowsTxt = plan.counts
    .filter((c) => c.rows > 0)
    .map((c) => `${c.table}=${c.rows}`)
    .join(", ");
  const kv = el("div", "plan-kv");
  const addKv = (k, v) => {
    kv.appendChild(el("span", "k", k));
    kv.appendChild(el("span", "v", v));
  };
  addKv(t("del.rows"), rowsTxt || "-");
  addKv(t("del.disk"), fmtBytes(plan.diskBytes));
  body.appendChild(kv);

  body.appendChild(el("p", "backup-note", t("del.backupNote")));
  body.appendChild(el("p", "backup-path", plan.backupsDir));
  if (STATE && STATE.zcodeRunning) {
    body.appendChild(el("p", "backup-note", t("del.limitedNote")));
  }

  $("confirmGo").disabled = false;
  $("confirmGo").textContent = t("del.confirm");
  $("confirmGo").onclick = async () => {
    $("confirmGo").disabled = true;
    $("confirmGo").textContent = t("del.running");
    $("confirmDlg").close();
    await executeDelete(ids);
  };
  $("confirmDlg").showModal();
}

async function executeDelete(ids) {
  // A deletion takes seconds (snapshot, delete, two integrity checks). Until
  // it returns nothing may start another one or reload the list, and the user
  // has to see that it is running - the confirm dialog used to close right
  // away and leave the window looking idle.
  BUSY = true;
  $("refreshBtn").disabled = true;
  renderTable();
  try {
    let res;
    try {
      res = await invoke("delete_execute", { ids });
    } catch (e) {
      toast(errText(e));
      return;
    }
    showResult(res);
  } finally {
    // success or not, the databases may have changed: reload what is left
    BUSY = false;
    $("refreshBtn").disabled = false;
    await refresh();
  }
}

function showResult(res) {
  LAST_RESULT = res.backupDir;
  const body = $("resultBody");
  body.textContent = "";
  const itg = res.integrity;
  // The backend verifies again after an automatic restore, so a restore that
  // worked arrives as passed:true + restored:true. Whether the deletion still
  // stands is `restored`, not `passed`: judged on `passed` alone this dialog
  // announced a rolled-back delete as "complete" with an "integrity check
  // passed" in the warning box and the statistics of rows that were put back.
  const restored = !!(itg && itg.restored);
  const failed = !!itg && !itg.passed;

  $("resultTitle").textContent = restored ? t("res.undone") : failed ? t("res.failed") : t("res.title");
  $("resultTitle").classList.toggle("danger", restored || failed);

  // statistics of a deletion that was undone would only mislead
  if (!restored) {
    const kv = el("div", "plan-kv");
    const addKv = (k, v) => {
      kv.appendChild(el("span", "k", k));
      kv.appendChild(el("span", "v", v));
    };
    const rows = res.deleted.map((c) => `${c.table}=${c.rows}`).filter((s) => !s.endsWith("=0")).join(", ");
    addKv(t("res.rows"), rows || "-");
    addKv(t("res.files"), String(res.disk.files));
    addKv(t("res.disk"), fmtBytes(res.disk.bytes));
    body.appendChild(kv);
  }

  body.appendChild(el("p", "", `${t("res.backup")}: `));
  body.appendChild(el("p", "backup-path", res.backupDir));

  if (itg) {
    const p = el("p", restored || failed ? "restore-warn" : "integrity-ok");
    p.textContent = restored ? t("res.restored") : failed ? t("res.restoreFailed") : t("res.integrityOk");
    body.appendChild(p);
    // a restore that ran but left the database failing reports why here too
    if (failed) {
      for (const e of itg.restoreErrors || []) body.appendChild(el("p", "restore-warn", e));
    }
    if (restored) {
      const d = el("details", "restore-log");
      d.appendChild(el("summary", "", t("detail.more")));
      for (const l of itg.restoreLog || []) d.appendChild(el("div", "small", l));
      body.appendChild(d);
    }
  }

  for (const w of res.warnings || []) body.appendChild(el("p", "restore-warn", `${t("res.warn")}: ${w}`));
  for (const e of res.disk.errors || []) body.appendChild(el("p", "restore-warn", e));

  $("resultOpenBackup").hidden = !res.backupDir;
  $("resultDlg").showModal();
}

// ---------- settings ----------

function renderSettings() {
  if (!STATE) return;
  $("dirInput").value = STATE.settings.zcodeDir || STATE.detectedDefault || "";
  $("backupsInput").value = STATE.settings.backupsDir || "";
  $("backupsInput").placeholder = STATE.backupsDir || "";
  $("backupsPath").textContent = STATE.backupsDir || "-";
  const chk = $("showSkippedChk");
  if (chk) chk.checked = !!(STATE.settings && STATE.settings.showSkippedRows);
  renderIdleSetting();
  renderPollSel();
}

/// Poll interval select: localized labels ("4 秒" / "4 s") + current value.
function renderPollSel() {
  const sel = $("pollSel");
  if (!sel) return;
  const current = (STATE && STATE.settings && STATE.settings.pollSeconds) || 4;
  sel.textContent = "";
  for (const v of [1, 2, 4, 10, 30]) {
    const o = document.createElement("option");
    o.value = String(v);
    o.textContent = `${v} ${t("unit.seconds")}`;
    sel.appendChild(o);
  }
  sel.value = String(current);
}

/// Unit currently held by #idleUnit (minutes per unit). A `change` event fires
/// after the <select> already shows the NEW unit, so the previous one is kept
/// here to convert the typed value. "1" = index.html's first <option> (minutes).
let idleUnitShown = "1";

/// Threshold display: pick the largest unit that divides the stored minutes
/// evenly (days → hours → minutes); saving converts back to minutes.
function renderIdleSetting() {
  const m = (STATE && STATE.settings && STATE.settings.idleMinutes) || 60;
  const unit = m % 1440 === 0 ? "1440" : m % 60 === 0 ? "60" : "1";
  $("idleUnit").value = unit;
  $("idleValue").value = String(m / Number(unit));
  idleUnitShown = unit;
}

/// Switching the unit keeps the duration and re-expresses the typed value in
/// the new unit. Deliberately NOT renderIdleSetting(): that rebuilds from the
/// SAVED value and would snap the select right back (the old bug).
function onIdleUnitChange() {
  const next = $("idleUnit").value;
  const text = $("idleValue").value;
  const value = (Number(text) * Number(idleUnitShown)) / Number(next);
  // 7 significant digits: every whole minute of the 1 min .. 365 d range
  // survives (at 100+ days the last digit is worth 0.07 min; 6 digits already
  // rounded 100.001 d to the wrong minute), float noise like 1/24 d is
  // stripped, so unit round-trips do not drift.
  $("idleValue").value = text !== "" && Number.isFinite(value)
    ? String(Number(value.toPrecision(7)))
    : text;
  idleUnitShown = next;
}

function bindSettings() {
  $("browseBtn").addEventListener("click", async () => {
    try {
      const picked = await invoke("pick_folder");
      if (picked) $("dirInput").value = picked;
    } catch (e) {
      toast(errText(e));
    }
  });
  $("detectBtn").addEventListener("click", async () => {
    try {
      STATE = await invoke("detect_zcode_dir");
      renderAll();
      await refresh();
      $("dirMsg").textContent = t("set.saved");
    } catch (e) {
      $("dirMsg").textContent = errText(e);
    }
  });
  $("saveDirBtn").addEventListener("click", async () => {
    const path = $("dirInput").value.trim();
    try {
      STATE = await invoke("set_zcode_dir", { path });
      $("dirMsg").textContent = t("set.saved");
      renderAll();
      await refresh();
      switchTab("sessions");
    } catch (e) {
      $("dirMsg").textContent = errText(e);
    }
  });
  $("idleUnit").addEventListener("change", onIdleUnitChange);
  $("saveIdleBtn").addEventListener("click", async () => {
    const factor = Number($("idleUnit").value);
    const raw = Number($("idleValue").value);
    if (!Number.isFinite(raw) || raw <= 0) {
      $("idleMsg").textContent = t("set.limitInvalid");
      return;
    }
    const minutes = Math.round(raw * factor);
    if (minutes < 1 || minutes > 525600) {
      $("idleMsg").textContent = t("set.limitRange");
      return;
    }
    try {
      const settings = await invoke("set_prefs", { language: null, theme: null, idleMinutes: minutes, pollSeconds: null, backupsDir: null });
      STATE.settings = settings;
      renderIdleSetting();
      $("idleMsg").textContent = t("set.limitSaved", { n: fmtDuration(STATE.settings.idleMinutes) });
      renderBanners();
      renderTable();
    } catch (e) {
      $("idleMsg").textContent = errText(e);
    }
  });
  $("openBackupsBtn").addEventListener("click", () => {
    if (STATE && STATE.backupsDir) invoke("reveal_path", { path: STATE.backupsDir }).catch(() => {});
  });
  $("pollSel").addEventListener("change", async () => {
    const seconds = Number($("pollSel").value);
    try {
      const settings = await invoke("set_prefs", { language: null, theme: null, idleMinutes: null, pollSeconds: seconds, backupsDir: null });
      STATE.settings = settings;
      startPolling();
      $("pollMsg").textContent = t("set.pollSaved", { n: STATE.settings.pollSeconds });
    } catch (e) {
      $("pollMsg").textContent = errText(e);
    }
  });
  $("browseBackupsBtn").addEventListener("click", async () => {
    try {
      const picked = await invoke("pick_folder");
      if (picked) $("backupsInput").value = picked;
    } catch (e) {
      toast(errText(e));
    }
  });
  const saveBackupsDir = async (value) => {
    try {
      const settings = await invoke("set_prefs", { language: null, theme: null, idleMinutes: null, pollSeconds: null, backupsDir: value });
      STATE = await invoke("app_state");
      STATE.settings = settings;
      // only this panel is refreshed: renderSettings() used to rewrite every
      // field, throwing away what had been typed into the data directory and
      // the threshold
      $("backupsInput").value = settings.backupsDir || "";
      $("backupsInput").placeholder = STATE.backupsDir || "";
      $("backupsPath").textContent = STATE.backupsDir || "-";
      $("backupsMsg").textContent = t("set.backupsSaved");
      // the state is newer than the last poll tick: limited mode may have changed
      renderBanners();
      renderTable();
      renderFooter();
    } catch (e) {
      $("backupsMsg").textContent = errText(e);
    }
  };
  $("saveBackupsBtn").addEventListener("click", () => saveBackupsDir($("backupsInput").value.trim()));
  $("resetBackupsBtn").addEventListener("click", () => saveBackupsDir(""));
  const chk = $("showSkippedChk");
  if (chk) {
    chk.addEventListener("change", async () => {
      try {
        const settings = await invoke("set_prefs", {
          language: null,
          theme: null,
          idleMinutes: null,
          pollSeconds: null,
          backupsDir: null,
          showSkippedRows: chk.checked,
        });
        STATE.settings = settings;
        $("skippedMsg").textContent = t("set.saved");
        renderBanners();
      } catch (e) {
        chk.checked = !!(STATE && STATE.settings && STATE.settings.showSkippedRows);
        $("skippedMsg").textContent = errText(e);
      }
    });
  }
}

// ---------- about card + changelog + licenses ----------

function renderAbout() {
  const body = $("aboutBody");
  if (!body) return;
  body.textContent = "";
  const card = el("div", "about-card");

  card.appendChild(el("div", "about-name", t("about.appName")));
  // unknown until the state has arrived: better blank than a made-up version
  const version = STATE && STATE.appVersion ? `V${STATE.appVersion}` : "";
  card.appendChild(el("div", "about-version", version));

  const author = el("div", "about-line");
  author.appendChild(el("span", "about-k", t("about.author")));
  author.appendChild(el("span", "about-v", t("about.authorValue")));
  card.appendChild(author);

  const gh = el("div", "about-line");
  gh.appendChild(el("span", "about-k", t("about.repo")));
  const link = el("a", "link", t("about.repoUrl"));
  link.href = "#";
  link.addEventListener("click", (e) => {
    e.preventDefault();
    invoke("open_external", { url: GITHUB_URL }).catch(() => {});
  });
  gh.appendChild(link);
  card.appendChild(gh);

  const btns = el("div", "about-btns");
  const notes = el("button", "", t("about.changelogBtn"));
  notes.addEventListener("click", openChangelog);
  const comps = el("button", "", t("about.licensesBtn"));
  comps.addEventListener("click", openLicenses);
  btns.appendChild(notes);
  btns.appendChild(comps);
  card.appendChild(btns);

  body.appendChild(card);
}

/// CHANGELOG.md is bilingual: `<!-- zh -->` / `<!-- en -->` comment markers
/// split each section into language blocks (markers don't render on GitHub).
function parseChangelog(text) {
  const sections = [];
  let cur = null;
  let lang = "all";
  for (const line of text.split(/\r?\n/)) {
    const h = line.match(/^##\s+\[(.+?)\]\s*(?:-\s*(.*))?$/);
    if (h) {
      cur = { version: h[1], date: (h[2] || "").trim(), lines: { all: [], zh: [], en: [] } };
      sections.push(cur);
      lang = "all";
      continue;
    }
    if (!cur) continue;
    const marker = line.match(/^<!--\s*(zh|en)\s*-->$/);
    if (marker) {
      lang = marker[1];
      continue;
    }
    if (line.startsWith("<!--")) continue;
    if (line.trim()) cur.lines[lang].push(line.trim());
  }
  return sections;
}

/// Append text to `parent` while rendering the small markdown subset used
/// by the CHANGELOG: **bold** and `inline code` (built via DOM — no HTML).
function appendInline(parent, text) {
  const re = /(\*\*[^*]+\*\*|`[^`]+`)/g;
  let last = 0;
  let m;
  while ((m = re.exec(text)) !== null) {
    if (m.index > last) parent.appendChild(document.createTextNode(text.slice(last, m.index)));
    const tok = m[0];
    if (tok.startsWith("**")) parent.appendChild(el("strong", "", tok.slice(2, -2)));
    else parent.appendChild(el("code", "inline-code", tok.slice(1, -1)));
    last = m.index + tok.length;
  }
  if (last < text.length) parent.appendChild(document.createTextNode(text.slice(last)));
}

async function openChangelog() {
  let text;
  try {
    text = await invoke("changelog_text");
  } catch (e) {
    toast(errText(e));
    return;
  }
  const body = $("changelogBody");
  body.textContent = "";
  const sections = parseChangelog(text);
  if (!sections.length) body.appendChild(el("p", "muted", "—"));
  sections.forEach((sec, i) => {
    if (i > 0) body.appendChild(el("div", "section-divider"));
    const head = el("div", "cl-head");
    head.appendChild(el("span", "cl-version", sec.version));
    if (sec.date) head.appendChild(el("span", "muted small", ` ${sec.date}`));
    body.appendChild(head);
    const pick =
      sec.lines[CURRENT_LANG] && sec.lines[CURRENT_LANG].length
        ? sec.lines[CURRENT_LANG]
        : sec.lines.all.length
          ? sec.lines.all
          : sec.lines.zh.length
            ? sec.lines.zh
            : sec.lines.en;
    let list = null;
    let lastItem = null;
    for (const line of pick) {
      if (line.startsWith("###")) {
        body.appendChild(el("h5", "cl-sub", line.replace(/^#+\s*/, "")));
        list = null;
        lastItem = null;
      } else if (line.startsWith("- ") || line.startsWith("* ")) {
        if (!list) {
          list = el("ul", "about-list");
          body.appendChild(list);
        }
        const li = el("li");
        appendInline(li, line.replace(/^[-*]\s*/, ""));
        list.appendChild(li);
        lastItem = li;
      } else if (!line.startsWith("#")) {
        if (lastItem) {
          // a wrapped bullet: the source breaks long bullets over several
          // lines, and each line used to become a paragraph of its own
          // (the English notes were a list plus a trail of fragments)
          lastItem.appendChild(document.createTextNode(" "));
          appendInline(lastItem, line);
        } else {
          const p = el("p", "small");
          appendInline(p, line);
          body.appendChild(p);
        }
      }
    }
  });
  $("changelogDlg").showModal();
}

async function openLicenses() {
  let table;
  let generated = true;
  try {
    const [rows, ok] = await Promise.all([
      invoke("third_party"),
      invoke("third_party_generated"),
    ]);
    table = rows;
    generated = ok;
  } catch (e) {
    toast(errText(e));
    return;
  }
  const body = $("licensesBody");
  body.textContent = "";
  if (!generated || !table.length) {
    body.appendChild(el("p", "muted", t("licenses.unavailable")));
  } else {
    const tbl = el("table", "license-table");
    const thead = el("thead");
    const hr = el("tr");
    for (const k of ["licenses.component", "licenses.version", "licenses.license"]) {
      hr.appendChild(el("th", "", t(k)));
    }
    thead.appendChild(hr);
    tbl.appendChild(thead);
    const tbody = el("tbody");
    for (const [name, version, license] of table) {
      const tr = el("tr");
      tr.appendChild(el("td", "", name));
      tr.appendChild(el("td", "", version));
      tr.appendChild(el("td", "", license));
      tbody.appendChild(tr);
    }
    tbl.appendChild(tbody);
    body.appendChild(tbl);
  }
  $("licensesDlg").showModal();
}

// ---------- help ----------

function renderHelp() {
  const body = $("helpBody");
  if (!body) return;
  body.textContent = "";
  body.appendChild(el("p", "", t("help.intro")));
  body.appendChild(el("h4", "", t("help.usageTitle")));
  const ul = el("ul", "about-list");
  for (const k of ["help.usage1", "help.usage2", "help.usage3", "help.usage4"]) ul.appendChild(el("li", "", t(k)));
  body.appendChild(ul);
  body.appendChild(el("h4", "", t("help.badgesTitle")));
  const ul2 = el("ul", "about-list");
  for (const k of ["help.badgeA", "help.badgeD", "help.badgeP", "help.badgeC", "help.badgeG"]) {
    ul2.appendChild(el("li", "", t(k)));
  }
  body.appendChild(ul2);
  body.appendChild(el("h4", "", t("help.dataTitle")));
  const ul3 = el("ul", "about-list");
  for (const k of ["help.data1", "help.data2"]) ul3.appendChild(el("li", "", t(k)));
  body.appendChild(ul3);
  body.appendChild(el("h4", "", t("help.layoutTitle")));
  const ul4 = el("ul", "about-list");
  for (const k of ["about.l1", "about.l2", "about.l3", "about.l4", "about.l5"]) {
    ul4.appendChild(el("li", "", t(k)));
  }
  body.appendChild(ul4);
}

// ---------- misc ----------

function bindDialogs() {
  $("toast").addEventListener("click", hideToast);
  document.querySelectorAll("[data-close]").forEach((btn) => {
    btn.addEventListener("click", () => $(btn.dataset.close).close());
  });
  $("confirmCancel").addEventListener("click", () => $("confirmDlg").close());
  $("resultClose").addEventListener("click", () => $("resultDlg").close());
  $("resultOpenBackup").addEventListener("click", () => {
    if (LAST_RESULT) invoke("reveal_path", { path: LAST_RESULT }).catch(() => {});
  });
}

/// Errors and diagnostics. They stay until clicked or dismissed with Escape:
/// the old auto-hide took multi-line messages - a list of refused sessions,
/// compatibility problems - away after six seconds, before they could be read.
function toast(msg) {
  const elx = $("toast");
  elx.textContent = msg;
  elx.hidden = false;
}

function hideToast() {
  $("toast").hidden = true;
}

function applyTheme(saved) {
  let theme = saved;
  if (!theme) {
    theme = window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches
      ? "dark"
      : "light";
  }
  document.documentElement.dataset.theme = theme;
}
