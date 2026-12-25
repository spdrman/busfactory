// Drives the release desktop app in WebKitGTK through tauri-driver and measures what the targets in
// docs/desktop/B1.5-phase1-gate.md name. Run by measure-310.sh; prints one JSON line.
import fs from "node:fs";

const [dataset, drivers, runsDir, app] = process.argv.slice(2);
const want = Math.min(Number(drivers), 200);
const base = `http://127.0.0.1:${process.env.DRIVER_PORT ?? 4444}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function wd(method, path, body) {
  const res = await fetch(base + path, { method, headers: { "content-type": "application/json" }, body: body && JSON.stringify(body) });
  const json = await res.json();
  if (!res.ok) throw new Error(`${path}: ${JSON.stringify(json.value).slice(0, 400)}`);
  return json.value;
}

const { sessionId } = await wd("POST", "/session", { capabilities: { alwaysMatch: { "tauri:options": { application: app } } } });
const session = `/session/${sessionId}`;
await wd("POST", `${session}/timeouts`, { script: 600_000 });

// The helpers every page script starts with.
const prelude = `
const done = arguments[arguments.length - 1];
const frame = () => new Promise((r) => requestAnimationFrame(r));
const painted = async () => { await frame(); await frame(); };
const until = async (f, what) => { const end = performance.now() + 120000; for (;;) { const v = f(); if (v) return v; if (performance.now() > end) throw new Error("timed out: " + what); await frame(); } };
const T = document.querySelector('section[aria-label="Trace"]');
const rows = () => T.querySelectorAll('[role="row"][aria-label^="Event "]');
// The timeline is virtualised (#311): positions come from the label, "Event 12, kind".
const position = (row) => Number(row.getAttribute("aria-label").slice(6).split(",")[0]);
const lastPosition = () => [...rows()].reduce((m, r) => Math.max(m, position(r)), 0);
`;
async function page(script, ...args) {
  const value = await wd("POST", `${session}/execute/async`, { script: `${prelude}(async () => { ${script} })().then(done, (e) => done({ error: String(e) }));`, args });
  if (value && value.error) throw new Error(value.error);
  return value;
}

const median = (v) => [...v].sort((a, b) => a - b)[Math.floor(v.length / 2)];
const p95 = (v) => [...v].sort((a, b) => a - b)[Math.min(v.length - 1, Math.ceil(v.length * 0.95) - 1)];
const round = (v) => Math.round(v);

// What the window showed when a stop failed.
process.on("uncaughtException", async (e) => {
  console.log(`${dataset}: ${e.stack}`);
  try {
    console.log(await wd("POST", `${session}/execute/sync`, { script: `const T = document.querySelector('section[aria-label="Trace"]'); return JSON.stringify({ drivers: T.querySelectorAll(".driver").length, rows: T.querySelectorAll('[role="row"][aria-label^="Event "]').length, last: Math.max(0, ...[...T.querySelectorAll('[role="row"][aria-label^="Event "]')].map((r) => parseInt(r.getAttribute("aria-label").slice(6), 10))), highestPainted: Math.max(0, ...Object.keys(window.__painted ?? {}).map(Number)), scroll: ((s) => s && [s.scrollTop, s.scrollHeight, s.clientHeight])(T.querySelector(".timeline__scroll")), timeline: [...T.querySelectorAll('[role="status"]')].map((e) => e.textContent), banner: document.querySelector(".banner")?.textContent, graph: T.querySelector(".graph__bar")?.textContent, size: [innerWidth, innerHeight], canvas: [T.querySelector(".graph__canvas")?.offsetWidth, T.querySelector(".graph__canvas")?.offsetHeight] });`, args: [] }));
  } catch (again) {
    console.log(`no page state: ${again.message}`);
  }
  process.exit(1);
});

const stop = (name) => console.log(`${dataset}: ${name}`);
// The shell can take longer than the session to appear, and the start-up fixture replay takes the
// window when it lands, so a run is only picked once both are done.
const sync = (script) => wd("POST", `${session}/execute/sync`, { script, args: [] });
const ready = `return !!document.getElementById("ws-nav-trace") && !!document.querySelector(".banner")?.textContent.includes("Recorded fixture");`;
for (let i = 0; i < 240 && !(await sync(ready)); i++) await sleep(500);
await sleep(3000);
await sync(`document.getElementById("ws-nav-trace").click()`);
await page(`await until(() => document.querySelector('select[aria-label="Recorded runs"]').options.length > 1, "run list");`);

const events = fs.readFileSync(`${runsDir}/run-1/events.jsonl`, "utf8").trimEnd().split("\n");
const total = events.length;

stop("first render");
// First render: five runs, each opened for the first time.
const first = [];
const skeleton = [];
for (let i = 1; i <= 5; i++) {
  const r = await page(`
    const [run, want] = arguments;
    const sel = document.querySelector('select[aria-label="Recorded runs"]');
    const set = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set;
    const t0 = performance.now();
    set.call(sel, run);
    sel.dispatchEvent(new Event("change", { bubbles: true }));
    await painted();
    const shell = performance.now() - t0;
    await until(() => T.querySelectorAll(".driver").length >= want && rows().length > 0, "first render");
    await painted();
    return [performance.now() - t0, shell];`, `run-${i}`, want);
  first.push(r[0]);
  skeleton.push(r[1]);
}
// The tail of the run on screen, which for a long run comes after the first screen.
const t0 = Date.now();
await page(`await until(() => lastPosition() >= arguments[0], "tail");`, total);
const tailMs = Date.now() - t0;

stop("selection");
const selections = await page(`
  const out = [];
  const n = T.querySelectorAll(".driver__main").length;
  for (let i = 0; i < 120; i++) {
    const b = T.querySelectorAll(".driver__main")[(i * 7 + 1) % n];
    const node = b.closest(".react-flow__node");
    const id = node.dataset.id.slice(node.dataset.id.indexOf("/") + 1);
    const lead = b.getAttribute("aria-label").startsWith("Driver lead");
    const t = performance.now();
    b.click();
    await until(() => {
      const panel = T.querySelector('[data-testid="inspector"]');
      return panel.querySelector("dd")?.textContent === id && b.getAttribute("aria-pressed") === "true" && (lead || panel.querySelector('[aria-label="Supporting event ids"]'));
    }, "selection " + id);
    await painted();
    out.push(performance.now() - t);
  }
  return out;`);

stop("pan and zoom");
const frames = await page(`
  const pane = T.querySelector(".react-flow__pane");
  const box = pane.getBoundingClientRect();
  const out = [];
  let t = await frame();
  for (let i = 0; i < 90; i++) {
    pane.dispatchEvent(new WheelEvent("wheel", { bubbles: true, cancelable: true, view: window, deltaY: i % 30 < 15 ? -40 : 40, clientX: box.x + box.width / 2, clientY: box.y + box.height / 2 }));
    const now = await frame();
    out.push(now - t);
    t = now;
  }
  return out;`);

// The numbers so far, so a live phase that fails still leaves them.
console.log(
  JSON.stringify({
    partial: dataset,
    first_render_ms: { median: round(median(first)), all: first.map(round) },
    selection_ms: { p95: round(p95(selections)), median: round(median(selections)), max: round(Math.max(...selections)) },
    pan_zoom_frame_ms: { p95: round(p95(frames)) },
  }),
);

// Selecting drivers narrowed the event list to one of them (#311), which would hide every other
// driver's appends: show all again and go back to the tail.
await page(`
  [...T.querySelectorAll("button")].find((b) => b.textContent.includes("only, show all"))?.click();
  await until(() => ![...T.querySelectorAll("button")].some((b) => b.textContent.includes("only, show all")), "the whole list");
  await painted();
  await until(() => { const s = T.querySelector(".timeline__scroll"); s.scrollTop = s.scrollHeight; return lastPosition() >= arguments[0]; }, "tail of the whole list");
  await painted();`, total);

// Live append: events written to the run on screen, timed from the write to the paint of their row.
const driverIds = [...new Set(events.map((l) => JSON.parse(l).driver_id).filter(Boolean))];
const template = events.map((l) => JSON.parse(l)).find((e) => e.kind === "tool_started");
const file = fs.openSync(`${runsDir}/run-5/events.jsonl`, "a");
let written = 0;
const wroteAt = [];
function append(n) {
  let text = "";
  for (let i = 0; i < n; i++) {
    const k = written + i;
    const pair = Math.floor(k / 2);
    const ms = (1_800_100_000_000 + k).toString(16).padStart(12, "0");
    const e = { ...template, event_id: `${ms.slice(0, 8)}-${ms.slice(8)}-7000-8000-000000000000`, kind: k % 2 ? "tool_completed" : "tool_started", driver_id: driverIds[(pair * 7) % driverIds.length], native: { tool_use_id: `live-${pair}` }, data: k % 2 ? null : { tool: "Read" } };
    text += JSON.stringify(e) + "\n";
  }
  fs.writeSync(file, text);
  const now = Date.now();
  for (let i = 0; i < n; i++) wroteAt.push(now);
  written += n;
}

await page(`
  window.__painted = {};
  window.__gap = 0;
  const seen = (row) => { const p = Number(row.getAttribute("aria-label").slice(6).split(",")[0]); requestAnimationFrame(() => requestAnimationFrame(() => { window.__painted[p] ??= Date.now(); })); };
  const event = (n) => n.nodeType === 1 && n.getAttribute("aria-label")?.startsWith("Event ");
  // A virtualised row is either added with its content or filled in once its window arrives.
  new MutationObserver((list) => list.forEach((m) => m.type === "attributes" ? event(m.target) && seen(m.target) : m.addedNodes.forEach((n) => event(n) && seen(n)))).observe(T.querySelector(".timeline__space"), { childList: true, subtree: true, attributes: true, attributeFilter: ["aria-label"] });
  let last = performance.now();
  const tick = (now) => { window.__gap = Math.max(window.__gap, now - last); last = now; requestAnimationFrame(tick); };
  requestAnimationFrame(tick);`);

async function stream(perSecond, seconds) {
  const start = Date.now();
  const all = perSecond * seconds;
  let sent = 0;
  while (sent < all) {
    const due = Math.min(all, Math.floor(((Date.now() - start) / 1000) * perSecond) + 1);
    if (due > sent) append(due - sent), (sent = due);
    await sleep(Math.max(5, 1000 / perSecond));
  }
}

stop("live append");
const liveFrom = written;
await stream(50, 60);
await page(`await until(() => window.__painted[arguments[0]], "live rows");`, total + written);
const paintedAt = await page(`return window.__painted;`);
// A row that scrolled past before it was painted has no time and is counted as missed.
const latency = [];
let missed = 0;
for (let k = liveFrom; k < written; k++) {
  const at = paintedAt[total + k + 1];
  if (at) latency.push(at - wroteAt[k]);
  else missed++;
}

stop("burst");
await page(`window.__gap = 0;`);
await stream(500, 10);
const burstEnd = Date.now();
await page(`await until(() => window.__painted[arguments[0]], "burst");`, total + written);
const caught = await page(`return [window.__painted[arguments[0]], window.__gap];`, total + written);

// The p95 of each 5 s of appends, to tell a steady cost from a stall.
stop(`p95 per 250 appends: ${Array.from({ length: Math.ceil(latency.length / 250) }, (_, i) => p95(latency.slice(i * 250, (i + 1) * 250))).join(" ")}`);
console.log(
  JSON.stringify({
    dataset,
    drivers: Number(drivers),
    events: total,
    first_render_ms: { median: round(median(first)), all: first.map(round) },
    first_state_painted_ms: round(Math.max(...skeleton)),
    tail_shown_after_ms: tailMs,
    selection_ms: { p95: round(p95(selections)), median: round(median(selections)), max: round(Math.max(...selections)) },
    pan_zoom_frame_ms: { p95: round(p95(frames)) },
    live_append_ms: { p95: round(p95(latency)), median: round(median(latency)), p95_first_third: round(p95(latency.slice(0, latency.length / 3))), p95_last_third: round(p95(latency.slice((2 * latency.length) / 3))), samples: latency.length, missed },
    burst: { caught_up_after_ms: caught[0] - burstEnd, longest_frame_gap_ms: round(caught[1]) },
  }),
);
await wd("DELETE", session);
