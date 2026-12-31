"use strict";
// Everything from the history is inserted with textContent, never as markup.
const $ = (id) => document.getElementById(id);
const SVG = "http://www.w3.org/2000/svg";
let all = [];
let titles = {};
let chosen = null;
let damaged = 0;

function el(tag, className, ...children) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  node.append(...children);
  return node;
}
function svg(tag, attributes) {
  const node = document.createElementNS(SVG, tag);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  return node;
}
async function load(path) {
  const response = await fetch(path);
  const body = await response.json();
  if (!response.ok) throw new Error(body.error || response.statusText);
  return body;
}
const plural = (count, word) => `${count.toLocaleString()} ${word}${count === 1 ? "" : "s"}`;
const when = (run) => new Date(run.startedAtMs).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "medium" });
const time = (ms) => (ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(1)} s`);

// Messages quote source with backticks; show those parts as code.
function prose(text) {
  return String(text).split("`").map((part, index) => (index % 2 ? el("code", "", part) : part));
}

function result(run) {
  const [kind, icon, text] = run.errors ? ["bad", "✕", "Errors"] : run.warnings ? ["warn", "!", "Warnings"] : ["ok", "✓", "Clean"];
  return el("span", "", el("span", `mark ${kind}`, icon), ` ${text}`);
}
function visible() {
  return all.filter((run) => (!$("label").value || run.label === $("label").value) && (!$("command").value || run.command === $("command").value));
}
function options(select, values) {
  const kept = select.value;
  select.replaceChildren(new Option("All", ""), ...[...new Set(values)].sort().map((value) => new Option(value || "(none)", value)));
  select.value = kept;
  if (select.selectedIndex < 0) select.value = "";
}

function tiles(runs) {
  const tile = (name, value, note) => el("div", "tile", el("div", "name", name), el("div", "value", value), el("div", "note", note));
  const [last, before] = runs;
  if (!last) return $("tiles").replaceChildren(tile("Runs", "0", "Record one with --log or --db"));
  const change = (key) => {
    if (!before) return "First recorded run";
    const by = last[key] - before[key];
    return by === 0 ? "Same as the run before" : `${Math.abs(by).toLocaleString()} ${by > 0 ? "more" : "fewer"} than the run before`;
  };
  const failing = runs.filter((run) => run.errors > 0).length;
  $("tiles").replaceChildren(
    tile("Latest run", result(last), when(last)),
    tile("Errors in latest run", last.errors.toLocaleString(), change("errors")),
    tile("Warnings in latest run", last.warnings.toLocaleString(), change("warnings")),
    tile("Runs with errors", failing.toLocaleString(), `of ${plural(runs.length, "run")} shown`),
  );
}

function tip(event, text) {
  const box = $("tip");
  box.textContent = text;
  box.hidden = false;
  const at = event.type === "focus" ? event.target.getBoundingClientRect() : { left: event.clientX, top: event.clientY };
  box.style.left = `${Math.max(8, Math.min(at.left + 14, innerWidth - box.offsetWidth - 8))}px`;
  box.style.top = `${Math.max(8, at.top - box.offsetHeight - 10)}px`;
}

function chart(runs) {
  const shown = runs.slice(0, 60).reverse();
  const box = $("chart");
  if (!shown.length) return box.replaceChildren(el("p", "", "No runs yet."));
  const width = Math.max(320, box.clientWidth), height = 190, left = 44, bottom = 22, top = 8;
  const plot = height - bottom - top;
  const most = Math.max(1, ...shown.map((run) => run.errors + run.warnings));
  const step = 10 ** Math.floor(Math.log10(most));
  const ceiling = [1, 2, 4, 6, 8, 10].map((by) => by * step).find((value) => value >= most);
  const y = (value) => top + plot - (value / ceiling) * plot;
  const root = svg("svg", { viewBox: `0 0 ${width} ${height}`, role: "group", "aria-label": "Errors and warnings per run, oldest first" });
  for (const value of ceiling > 1 ? [0, ceiling / 2, ceiling] : [0, 1]) {
    if (!Number.isInteger(value)) continue;
    root.append(svg("line", { class: "grid", x1: left, x2: width, y1: y(value), y2: y(value) }));
    const text = svg("text", { x: left - 8, y: y(value) + 4, "text-anchor": "end" });
    text.textContent = value.toLocaleString();
    root.append(text);
  }
  const slot = Math.min(40, (width - left) / shown.length);
  const bar = Math.max(2, Math.min(22, slot - 2));
  shown.forEach((run, index) => {
    const x = left + index * slot + (slot - bar) / 2;
    const errors = (run.errors / ceiling) * plot, warnings = (run.warnings / ceiling) * plot;
    const gap = errors && warnings > 3 ? 2 : 0;
    if (errors) root.append(svg("rect", { class: "error", x, width: bar, y: top + plot - errors, height: errors, rx: warnings ? 0 : Math.min(3, errors / 2) }));
    if (warnings) root.append(svg("rect", { class: "warning", x, width: bar, y: top + plot - errors - warnings, height: Math.max(1, warnings - gap), rx: Math.min(3, warnings / 2) }));
    const text = `${when(run)}\n${plural(run.errors, "error")}, ${plural(run.warnings, "warning")} in ${plural(run.files, "file")}`;
    const hit = svg("rect", { class: "hit", x: left + index * slot, y: top, width: slot, height: plot, tabindex: 0, role: "button", "aria-label": text });
    hit.addEventListener("mousemove", (event) => tip(event, text));
    hit.addEventListener("focus", (event) => tip(event, text));
    for (const name of ["mouseleave", "blur"]) hit.addEventListener(name, () => { $("tip").hidden = true; });
    hit.addEventListener("click", () => open(run.id));
    hit.addEventListener("keydown", (event) => { if (event.key === "Enter" || event.key === " ") { event.preventDefault(); open(run.id); } });
    root.append(hit);
  });
  const sameDay = new Date(shown[0].startedAtMs).toDateString() === new Date(shown.at(-1).startedAtMs).toDateString();
  const axis = sameDay ? { hour: "numeric", minute: "2-digit" } : { month: "short", day: "numeric" };
  for (const [run, x, anchor] of [[shown[0], left, "start"], [shown.at(-1), Math.max(left + slot * shown.length, 300), "end"]].slice(0, shown.length)) {
    const text = svg("text", { x, y: height - 4, "text-anchor": anchor });
    text.textContent = new Date(run.startedAtMs).toLocaleString(undefined, axis);
    root.append(text);
  }
  box.replaceChildren(root);
}

function codes(runs) {
  const total = {};
  for (const run of runs) for (const [code, count] of Object.entries(run.codes)) total[code] = (total[code] || 0) + count;
  const last = runs[0] ? runs[0].codes : {};
  const rows = Object.entries(total).sort((a, b) => (last[b[0]] || 0) - (last[a[0]] || 0) || b[1] - a[1]);
  $("codes").replaceChildren(...rows.map(([code, count]) => el("tr", "",
    el("td", "code nowrap", code), el("td", "", ...prose(titles[code] || "")),
    el("td", "number", (last[code] || 0).toLocaleString()), el("td", "number", count.toLocaleString()))));
  if (!rows.length) $("codes").append(el("tr", "", el("td", "", "No findings.")));
}

function table(runs) {
  $("runs").replaceChildren(...runs.map((run) => {
    const link = el("button", "link", when(run));
    link.type = "button";
    const row = el("tr", run.id === chosen ? "chosen" : "",
      el("td", "nowrap", link), el("td", "break", run.label), el("td", "nowrap", run.command), el("td", "nowrap", result(run)),
      el("td", "number", run.files.toLocaleString()), el("td", "number", run.errors.toLocaleString()),
      el("td", "number", run.warnings.toLocaleString()), el("td", "number", time(run.durationMs)));
    row.addEventListener("click", () => open(run.id));
    return row;
  }));
}

async function open(id) {
  try {
    const run = await load(`/api/v1/runs/${id}`);
    chosen = id;
    $("detail-title").textContent = `Run ${id}`;
    const omitted = run.omittedFindings ? ` ${plural(run.omittedFindings, "more finding")} not stored.` : "";
    $("detail-note").textContent = `${when(run)}, ${run.command}, checker ${run.checkerVersion}. ${plural(run.findings.length, "finding")}.${omitted}`;
    $("findings").replaceChildren(...run.findings.map((finding) => el("tr", "",
      el("td", "code break", finding.line ? `${finding.path}:${finding.line}:${finding.column}` : finding.path),
      el("td", "code nowrap", el("span", `mark ${finding.severity === "error" ? "bad" : "warn"}`, finding.severity === "error" ? "✕" : "!"), ` ${finding.code}`),
      el("td", "break", ...prose(finding.message)))));
    $("detail").hidden = false;
    draw();
    $("detail").focus({ preventScroll: true });
    $("detail").scrollIntoView({ block: "start" });
  } catch (error) {
    $("status").textContent = `Cannot open run: ${error.message}`;
  }
}

function draw() {
  const runs = visible();
  tiles(runs); chart(runs); codes(runs); table(runs);
  $("status").textContent = damaged ? `${plural(damaged, "damaged log line")} skipped` : "";
}

async function refresh() {
  try {
    const page = await load("/api/v1/runs?limit=200");
    const same = page.runs.length === all.length && page.damagedLines === damaged && page.runs.every((run, index) => run.id === all[index].id);
    if (same && all.length) { $("status").textContent = damaged ? `${plural(damaged, "damaged log line")} skipped` : ""; return; }
    all = page.runs;
    damaged = page.damagedLines;
    options($("label"), all.map((run) => run.label));
    options($("command"), all.map((run) => run.command));
    draw();
  } catch (error) {
    $("status").textContent = `Cannot load runs: ${error.message}`;
  }
}

$("filters").addEventListener("change", draw);
$("filters").addEventListener("submit", (event) => event.preventDefault());
addEventListener("resize", () => chart(visible()));
load("/api/v1/codes").then((page) => { titles = Object.fromEntries(page.codes.map((entry) => [entry.code, entry.title])); }, () => {}).then(refresh);
setInterval(() => { if (!document.hidden) refresh(); }, 10000);
