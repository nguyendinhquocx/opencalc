// Locale, message lookup and the user-facing wording of errors and tips.
//
// Split out of the single `editor.js` under `MNT-005`. The shared state
// stays in `editor.js` and is imported here as a live binding: every
// function below only *reads* it, which is what made the move safe to do
// without touching a single body.

import { COMMAND_ID_VI, COMMAND_LABEL_VI, EDITOR_MESSAGES } from "./editor.i18n.catalogs.js";
import { TIP_VI } from "./editor.i18n.tips.vi.js";
import { all as commandList, command as commandDescriptor } from "./commands.js";
import { DESCRIPTIONS, FILE_RAIL, TABS, modelCommandIds } from "./ribbon.model.js";
import {
  byId,
  locale,
  menuMnemonics,
  messages,
  on,
  qsa,
  renderPresence,
  select,
  setLocale,
  sigEl,
  status,
  tipEl,
  tipTimer,
  updateCellMode,
  wasStopped,
} from "./editor.core.js";

export function fmtNum(n) {
  return Number.isFinite(n) ? (Math.round(n * 1e6) / 1e6).toLocaleString() : String(n);
}

export function friendlyFormulaError(err) {
  const m = err.replace(/^\[OC-[A-Z0-9-]+\]\s*/, ""); // drop the internal code
  if (/end of input/i.test(m)) return t("error.formula.incomplete", "the formula looks incomplete — check for a missing value or a closing ‘)’.");
  const token = m.match(/unexpected token:\s*(.+)$/i);
  if (token) {
    const sym = { Star: "*", Plus: "+", Minus: "-", Slash: "/", Caret: "^", RParen: "‘)’", LParen: "‘(’", Comma: "‘,’", Percent: "‘%’" }[token[1].trim()] || token[1].trim();
    return t("error.formula.unexpected", `unexpected %{token} — check the formula syntax.`).replace("%{token}", sym);
  }
  return m;
}

export function t(key, fallback, values = {}) {
  let value = messages.get(locale)?.[key] ?? fallback;
  if (typeof value !== "string") return value;
  for (const [name, replacement] of Object.entries(values)) {
    value = value.replaceAll(`%{${name}}`, String(replacement));
  }
  return value;
}

function registerTipMessages() {
  const english = messages.get("en-US") ?? {};
  const vietnamese = messages.get("vi") ?? {};
  for (const [id, description] of Object.entries(DESCRIPTIONS)) {
    english[`tip.${id}`] ??= description;
    vietnamese[`tip.${id}`] ??= TIP_VI[`tip.${id}`] ?? description;
  }
  for (const rail of FILE_RAIL) {
    for (const section of rail.sections || []) {
      for (const item of section.items) {
        const key = item.id === "file.save" ? "tip.file.save.rail" : `tip.${item.id}`;
        english[key] ??= item.desc;
        vietnamese[key] ??= TIP_VI[key] ?? TIP_VI[`tip.${item.id}`] ?? item.desc;
      }
    }
  }
  messages.set("en-US", english);
  messages.set("vi", vietnamese);
}

function registerUiCopyMessages() {
  const english = messages.get("en-US") ?? {};
  const vietnamese = messages.get("vi") ?? {};
  const slug = (source) => source.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
  for (const [source, translated] of Object.entries(COMMAND_LABEL_VI)) {
    const key = `ui.copy.${slug(source)}`;
    english[key] ??= source;
    vietnamese[key] ??= translated;
  }
  for (const [key, source] of Object.entries(EDITOR_MESSAGES["en-US"])) {
    if (!key.startsWith("dialog.") || typeof source !== "string" || source.includes("%{")) continue;
    const translated = EDITOR_MESSAGES.vi[key];
    if (translated === undefined) continue;
    const copyKey = `ui.copy.${slug(source)}`;
    english[copyKey] ??= source;
    vietnamese[copyKey] ??= translated;
  }
  messages.set("en-US", english);
  messages.set("vi", vietnamese);
}

export function initializeI18n() {
  for (const [code, catalog] of Object.entries(EDITOR_MESSAGES)) {
    messages.set(code, { ...catalog });
  }
  registerTipMessages();
  registerUiCopyMessages();
}

export function setMessages(forLocale, map) {
  messages.set(forLocale, { ...(messages.get(forLocale) ?? {}), ...map });
  relabel();
}

/// Ensure every command's localization key is stable and present in both
/// catalogs. English labels come from the live registry; the command id is
/// never translated, slugified again, or sent to dispatch in localized form.
function modelLabels() {
  const labels = new Map();
  const walk = (item) => {
    if (item.kind === "rows") { for (const row of item.rows) row.forEach(walk); return; }
    if (item.kind === "heading") return;
    labels.set(item.id, item.label);
    for (const id of item.menu || []) {
      if (typeof id !== "string") continue;
      const command = commandDescriptor(id);
      if (command?.label) labels.set(id, command.label);
    }
  };
  for (const tab of TABS) for (const group of tab.groups) group.items.forEach(walk);
  for (const rail of FILE_RAIL) for (const section of rail.sections || []) {
    for (const item of section.items) labels.set(item.id, item.label);
  }
  for (const id of modelCommandIds()) {
    if (!labels.has(id)) {
      const command = commandDescriptor(id);
      if (command?.label) labels.set(id, command.label);
    }
  }
  return labels;
}

export function registerCommandMessages(commands = commandList()) {
  const english = messages.get("en-US") ?? {};
  const vietnamese = messages.get("vi") ?? {};
  const labels = modelLabels();
  for (const id of modelCommandIds()) {
    const key = `command.${id}`;
    const label = labels.get(id) || id;
    english[key] ??= label;
    vietnamese[key] ??= COMMAND_ID_VI[id] ?? COMMAND_LABEL_VI[label] ?? label;
  }
  for (const command of commands) {
    if (!command?.id || !command?.label) continue;
    const key = `command.${command.id}`;
    english[key] ??= command.label;
    vietnamese[key] ??= COMMAND_ID_VI[command.id] ?? COMMAND_LABEL_VI[command.label] ?? command.label;
  }
  messages.set("en-US", english);
  messages.set("vi", vietnamese);
  return { english, vietnamese };
}

export function catalogCoverage() {
  registerCommandMessages();
  registerTipMessages();
  registerUiCopyMessages();
  const vi = messages.get("vi") ?? {};
  const missingCommands = modelCommandIds().filter((id) => !vi[`command.${id}`]);
  const missingTabs = TABS.filter((tab) => !vi[`ribbon.tab.${tab.id}`]).map((tab) => tab.id);
  const slug = (source) => source.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
  const missingGroups = TABS.flatMap((tab) => tab.groups
    .map((group) => `ribbon.group.${tab.id}.${slug(group.label)}`)
    .filter((key) => !vi[key]));
  const missingFiles = FILE_RAIL.filter((entry) => !vi[`ribbon.file.${entry.id}`]).map((entry) => entry.id);
  const missingTips = [...Object.keys(DESCRIPTIONS), ...FILE_RAIL.flatMap((rail) =>
    (rail.sections || []).flatMap((section) => section.items.map((item) => item.id))),
  ]
    .map((id) => id === "file.save" ? "tip.file.save.rail" : `tip.${id}`)
    .filter((key) => !vi[key]);
  const missingMessages = Object.keys(EDITOR_MESSAGES["en-US"]).filter((key) => !(key in vi));
  const english = messages.get("en-US") ?? {};
  const missingUiCopy = Object.keys(english).filter((key) => key.startsWith("ui.copy.") && !(key in vi));
  return { commands: modelCommandIds().length, tips: Object.keys(DESCRIPTIONS).length, missingCommands, missingTabs, missingGroups, missingFiles, missingTips, missingMessages, missingUiCopy };
}

export function setLocalePicker(on) {
  const box = byId("locale-picker");
  if (box) box.hidden = !on;
  syncLocalePicker();
}

export function syncLocalePicker() {
  const select = byId("locale-select");
  if (!select) return;
  const locales = availableLocales();
  if (select.options.length !== locales.length) {
    select.textContent = "";
    for (const code of locales) {
      const option = document.createElement("option");
      option.value = code;
      // The language's own name where the platform knows it, because a picker
      // that lists "German" to a German speaker is a picker for someone else.
      let label = code;
      try {
        label = new Intl.DisplayNames([code], { type: "language" }).of(code.split("-")[0]) ?? code;
      } catch { /* an unknown tag keeps its code, which is still choosable */ }
      option.textContent = label;
      select.append(option);
    }
    select.onchange = () => setLocale(select.value);
  }
  select.value = locale;
}

export function getLocale() {
  return locale;
}

export function availableLocales() {
  return ["en-US", ...[...messages.keys()].filter((l) => l !== "en-US")].sort();
}

export function relabelMenubar() {
  menuMnemonics.clear();
  for (const btn of qsa(".menubar .menu-top")) {
    const english = btn.dataset.ocLabel ?? btn.textContent;
    const name = t(`command.${btn.dataset.ocCommand}`, english);
    const index = Number(btn.dataset.ocMenuIndex ?? -1);
    let at = [...name].findIndex((ch) => !menuMnemonics.has(ch.toLowerCase()));
    if (at < 0) at = 0; // every letter taken: no mnemonic, but still labelled
    const key = name[at].toLowerCase();
    if (!menuMnemonics.has(key) && index >= 0) menuMnemonics.set(key, index);
    // The letter is wrapped so it can be underlined without changing layout.
    // Built as nodes rather than markup: a translated label is host-supplied
    // text and must not be able to inject elements.
    btn.textContent = "";
    btn.append(name.slice(0, at));
    const mn = document.createElement("span");
    mn.className = "mn";
    mn.textContent = name[at];
    btn.append(mn, name.slice(at + 1));
    btn.setAttribute("aria-keyshortcuts", `Alt+${name[at].toUpperCase()}`);
  }
}

function setTranslatedText(node, value) {
  const text = [...node.childNodes].find((child) => child.nodeType === Node.TEXT_NODE);
  if (text) text.nodeValue = value;
  else if (!node.firstChild) node.textContent = value;
  else node.insertBefore(document.createTextNode(value), node.firstChild);
}

export function relabel() {
  registerCommandMessages();
  relabelMenubar();
  for (const node of qsa("[data-rb-i18n-key]")) {
    setTranslatedText(node, t(node.dataset.rbI18nKey, node.dataset.rbI18nFallback));
  }
  for (const node of qsa("[data-rb-i18n-attr-key]")) {
    node.setAttribute(
      node.dataset.rbI18nAttr,
      t(node.dataset.rbI18nAttrKey, node.dataset.rbI18nAttrFallback),
    );
  }
  for (const node of qsa("[data-rb-i18n-tip-key]")) {
    node.dataset.tipTitle = t(node.dataset.rbI18nTipKey, node.dataset.rbI18nTipFallback);
    if (node.dataset.rbI18nDescKey) {
      node.dataset.tipDesc = t(node.dataset.rbI18nDescKey, node.dataset.rbI18nDescFallback);
    }
  }
  for (const node of qsa("[data-i18n-key]")) {
    setTranslatedText(node, t(node.dataset.i18nKey, node.dataset.i18nFallback));
  }
  // The roster's own strings come from the catalogue too, and it is built in
  // JS rather than carried in the markup, so a language change has to rebuild
  // it. A no-op outside a session.
  renderPresence();
  for (const node of qsa("[data-oc-label]")) {
    if (node.classList.contains("menu-top")) continue; // handled above
    const id = node.dataset.ocCommand;
    const english = node.dataset.ocLabel;
    const text = id ? t(`command.${id}`, english) : english;
    const slot = node.querySelector(".mi-label");
    if (slot) slot.textContent = text;
    else node.textContent = text;
  }
  for (const node of qsa("[data-oc-tip]")) {
    const text = t(`tip.${node.dataset.ocCommand ?? node.id}`, node.dataset.ocTip);
    // Write it back where the tooltip is actually read from. A tipified node
    // has no `title` any more — setting one would translate nothing and
    // resurrect the native bubble beside our own.
    if (node.dataset.tip !== undefined) {
      node.dataset.tip = text;
      node.setAttribute("aria-label", text);
    } else {
      node.title = text;
    }
  }
  updateCellMode();
}

export function setTip(node, text) {
  // Unchanged writes are skipped: this runs every frame for undo/redo, and a
  // same-value write is still a DOM mutation that observers pay for.
  if (node.dataset.tip !== undefined) { if (node.dataset.tip !== text) node.dataset.tip = text; }
  else if (node.title !== text) node.title = text;
  if (node.getAttribute("aria-label") !== text) node.setAttribute("aria-label", text);
}

export function tipify(node) {
  const t = node.getAttribute("title");
  if (!t) return;
  node.dataset.tip = t;
  if (!node.getAttribute("aria-label")) node.setAttribute("aria-label", t);
  node.removeAttribute("title");
}

export function showTip(node) {
  if (!tipEl || !node.dataset.tip) return;
  tipEl.textContent = node.dataset.tip;
  tipEl.hidden = false;
  const r = node.getBoundingClientRect();
  const tw = tipEl.offsetWidth, th = tipEl.offsetHeight;
  let left = Math.max(6, Math.min(r.left + r.width / 2 - tw / 2, window.innerWidth - tw - 6));
  let top = r.bottom + 6;
  if (top + th > window.innerHeight - 6) top = r.top - th - 6;
  tipEl.style.left = left + "px";
  tipEl.style.top = top + "px";
  tipEl.classList.add("show");
}

export function hideTip() {
  clearTimeout(tipTimer);
  if (tipEl) { tipEl.classList.remove("show"); tipEl.hidden = true; }
}

export function friendlyOpenError(err, name, isText) {
  const text = String(err && err.message ? err.message : err);
  // Checked first, and by code: a stopped open is not a complaint about the
  // file, and telling someone their perfectly good workbook is unreadable
  // because it was large is worse than saying nothing.
  if (wasStopped(err)) {
    return t("error.open.timeout", `${name} was taking too long, so it was stopped — nothing was loaded`, { name });
  }
  if (/is not a format this build can open/.test(text)) return text;
  if (/zip|central directory|not a valid/i.test(text)) {
    return t("error.open.xlsx", `${name} is not a readable .xlsx — if it is an older .xls, re-save it as .xlsx first`, { name });
  }
  if (/limit|too (large|many)|bound/i.test(text)) {
    return t("error.open.limit", `${name} exceeds this build's size limits and was not opened`, { name });
  }
  if (/utf-?8|invalid|encoding/i.test(text) && isText) {
    return t("error.open.utf8", `${name} is not text this build can decode — try saving it as UTF-8 CSV`, { name });
  }
  return t("error.open.generic", `could not open ${name}: ${text}`, { name, error: text });
}

export function hideSignatureTip() { if (sigEl) sigEl.hidden = true; }

export function errText(e) {
  return String((e && e.message) || e).replace(/^Error:\s*/, "");
}

/// A refusal Excel answers with a message box rather than a line of text is
/// raised by this hook instead of being painted (XL-UX-174). Registered by
/// `editor.dialogs.js`, which owns the box; returns `true` when it took it.
// `var` with no initializer, on purpose: `editor.dialogs.js` registers the
// hook while its module evaluates, which an import cycle can run before this
// module's own body — a `let` would throw there, and an initializer would
// reset the hook afterwards.
var statusAlert; // eslint-disable-line no-var
export function setStatusAlert(fn) { statusAlert = fn; }

export function statusError(text) {
  const key = text.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
  text = t(`status.${text}`, t(`ui.copy.${key}`, text));
  if (statusAlert && statusAlert(text)) return;
  status.textContent = "";
  const span = document.createElement("span");
  span.className = "err";
  span.textContent = text;
  status.appendChild(span);
}
