// #313: the real shell, through tauri-driver and WebKitGTK. What the replayed specs cannot show:
// the built app starts and reads runs through its own commands, and the webview can reach nothing
// else. Plain WebDriver over fetch, so no extra npm dependency. Started by run.sh.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { after, before, test } from "node:test";

const BASE = "http://127.0.0.1:4444";
let driver;
let session;

async function wd(method, path, body) {
  const res = await fetch(BASE + path, { method, headers: { "content-type": "application/json" }, body: body && JSON.stringify(body) });
  const json = await res.json();
  if (!res.ok) throw new Error(`${method} ${path}: ${JSON.stringify(json.value)}`);
  return json.value;
}

/** Runs `body` in the page; it may await, and what it returns comes back. */
const page = (body, ...args) =>
  wd("POST", `/session/${session}/execute/async`, {
    script: `const done = arguments[arguments.length - 1]; const args = [...arguments].slice(0, -1);
      (async () => { ${body} })().then((v) => done({ ok: v ?? null }), (e) => done({ threw: String(e) }));`,
    args,
  }).then((r) => {
    if (r.threw !== undefined) throw new Error(r.threw);
    return r.ok;
  });

/** Calls a command the way the app does and says how it went. */
const invoke = (cmd, args) =>
  page(
    `try { return { ok: await window.__TAURI_INTERNALS__.invoke(args[0], args[1]) }; }
     catch (e) { return { refused: String(e) }; }`,
    cmd,
    args ?? {},
  );

async function until(what, body) {
  for (let i = 0; i < 300; i++) {
    if (await page(body).catch(() => false)) return;
    await new Promise((r) => setTimeout(r, 200));
  }
  assert.fail(`never saw ${what}: ${await page("return document.body.innerText")}`);
}

before(async () => {
  // The app's project is the directory it starts in, which it inherits from the driver.
  driver = spawn("tauri-driver", ["--port", "4444"], { stdio: "inherit", cwd: process.env.PROJECT });
  for (let i = 0; ; i++) {
    try {
      await fetch(BASE + "/status");
      break;
    } catch (e) {
      if (i > 50) throw e;
      await new Promise((r) => setTimeout(r, 200));
    }
  }
  const made = await wd("POST", "/session", { capabilities: { alwaysMatch: { "tauri:options": { application: process.env.APP } } } });
  session = made.sessionId;
  await wd("POST", `/session/${session}/timeouts`, { script: 30000 });
});

after(async () => {
  if (session) await wd("DELETE", `/session/${session}`).catch(() => {});
  driver?.kill();
});

test("the built app starts on the labelled fixture and draws its agents", async () => {
  await until("the fixture banner", `return document.body.innerText.includes("Recorded fixture, not a live run")`);
  // The graph is drawn once its workspace is on screen.
  await page(`[...document.querySelectorAll('nav[aria-label="Workspaces"] button')].find((b) => b.textContent === "Run").click();`);
  await until("three agents", `return document.querySelectorAll('section[aria-label="Run"] .agent').length === 3`);
});

test("a recorded run on disk is listed and opened", async () => {
  await until("the run in the list", `return !!document.querySelector('option[value="run-delegation"]')`);
  await page(`const s = document.querySelector('select[aria-label="Recorded runs"]');
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set.call(s, "run-delegation");
    s.dispatchEvent(new Event("change", { bubbles: true }));`);
  await until("the recorded run banner", `return document.body.innerText.includes("read from this machine's traces")`);
});

test("the command palette opens from the keyboard", async () => {
  await page(`window.dispatchEvent(new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true }));`);
  await until("the palette", `return !!document.querySelector('[role="dialog"] [role="combobox"]')`);
});

const design = async (command) => JSON.parse((await invoke("designer", { request: JSON.stringify({ schema_version: 1, command }) })).ok);

test("a workflow is written through the real shell and read back", async () => {
  const at = { scope: "user", name: "shell-313" };
  const step = { origin: null, id: null, agent: "general", prompt: "{{input}}", model: null, gate: null, retries: 0, runtime: "busfactory", mode: "busfactory_managed", parent: null, requires: [], isolation: "none", output: "summary", position: null };
  const draft = { description: "from the shell test", revision: null, steps: [step], routes: [], limits: null, approvals: [] };
  const saved = await design({ op: "save", to: at, from: null, draft, expected: null });
  assert.equal(saved.status, "ok", JSON.stringify(saved));
  const opened = await design({ op: "open", from: at });
  assert.equal(opened.reply.draft.description, "from the shell test", JSON.stringify(opened));
});

test("the designer takes no path, and writes no gate", async () => {
  for (const name of ["../../../etc/passwd", "/etc/passwd", "a/b"]) {
    const r = await design({ op: "open", from: { scope: "user", name } });
    assert.equal(r.status, "error", `${name}: ${JSON.stringify(r)}`);
    assert.ok(!r.error.message.includes("root:"), r.error.message);
  }
  const opened = await design({ op: "open", from: { scope: "user", name: "shell-313" } });
  const draft = { ...opened.reply.draft, steps: opened.reply.draft.steps.map((s) => ({ ...s, gate: "touch /tmp/shell-313-gate" })) };
  const at = { scope: "user", name: "shell-313-gate" };
  const r = await design({ op: "save", to: at, from: null, draft: { ...draft, revision: null }, expected: null, allow_gates: true });
  assert.equal(r.status, "error", JSON.stringify(r));
  assert.match(r.error.message, /does not add or change one/);
});

test("no shell, filesystem, opener, http, event or window command is granted", async () => {
  for (const [cmd, args] of [
    ["plugin:shell|execute", { program: "id" }],
    ["plugin:fs|read_text_file", { path: "/etc/hostname" }],
    ["plugin:opener|open_url", { url: "https://example.com" }],
    ["plugin:http|fetch", { url: "https://example.com" }],
    ["plugin:event|listen", { event: "x", handler: 0 }],
    ["plugin:window|create", { options: { label: "second" } }],
    ["plugin:webview|create_webview_window", { options: { label: "second" } }],
    ["plugin:app|version", {}],
  ]) {
    const r = await invoke(cmd, args);
    assert.ok(r.refused, `${cmd} answered: ${JSON.stringify(r)}`);
  }
  assert.equal(await page("return typeof window.__TAURI__"), "undefined");
});

test("the bridge takes no path and no command outside its closed set", async () => {
  const ask = (command) => ({ source: "runs", request: JSON.stringify({ schema_version: 1, command }) });
  const ok = await invoke("bridge", ask({ cmd: "list_runs" }));
  assert.equal(JSON.parse(ok.ok).status, "ok", JSON.stringify(ok));
  assert.ok((await invoke("bridge", { source: "/etc", request: "{}" })).refused, "a directory as the source");
  for (const command of [{ cmd: "run_process", program: "id" }, { cmd: "events", run: "../../../etc" }, { cmd: "events", run: "/etc" }]) {
    const reply = JSON.parse((await invoke("bridge", ask(command))).ok);
    assert.equal(reply.status, "error", JSON.stringify(reply));
    assert.ok(["bad_request", "unknown_run"].includes(reply.error.code), reply.error.code);
  }
});

test("the content security policy keeps the page from reaching a server", async () => {
  let hits = 0;
  const server = createServer((_, res) => {
    hits += 1;
    res.writeHead(200, { "access-control-allow-origin": "*" }).end("reached");
  });
  await new Promise((r) => server.listen(4999, "127.0.0.1", r));
  try {
    const got = await page(`try { await fetch("http://127.0.0.1:4999/"); return "reached"; } catch { return "blocked"; }`);
    assert.equal(got, "blocked");
    assert.equal(hits, 0);
  } finally {
    server.close();
  }
});

// The Phase 2 exit gate: the same path as exit-gate-313.spec.ts, through the real host, the real
// `busfactory` and an installed extension. The CLI behind the extension is the stand-in run.sh
// writes, which plays a recorded Codex stream, and waits first when the task says "slow".

/** `document` helpers for the page scripts below: React only sees a value set the native way. */
const dom = `
  const [a, b] = args;
  const section = (name) => document.querySelector('section[aria-label="' + name + '"]');
  const button = (root, text) => [...root.querySelectorAll("button")].find((e) => e.textContent.trim() === text && !e.disabled);
  const field = (root, text) => {
    const label = [...root.querySelectorAll("label")].find((l) => l.firstChild?.textContent.trim().startsWith(text));
    return label?.querySelector("input, textarea, select");
  };
  const set = (el, value) => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), "value").set.call(el, value);
    el.dispatchEvent(new Event(el.tagName === "SELECT" ? "change" : "input", { bubbles: true }));
  };
  const cards = () => [...document.querySelectorAll('article[aria-label^="Run gate-313 "]')];
`;

/** Runs `body` until it returns true; it returns false while what it needs is not there yet. */
const when = (what, body, a = null, b = null) =>
  until(what, `const args = ${JSON.stringify([a, b])}; ${dom} ${body}`);

const press = (name, text) =>
  when(`${text} in ${name}`, `const e = button(section(a), b); if (!e) return false; e.click(); return true;`, name, text);
const type = (name, label, value) =>
  when(`${label} in ${name}`, `const e = field(section(a), b[0]); if (!e) return false; set(e, b[1]); return true;`, name, [label, value]);
const go = (workspace) =>
  page(`[...document.querySelectorAll('nav[aria-label="Workspaces"] button')].find((b) => b.textContent === "${workspace}").click();`);

async function start(task) {
  await when("the workflow in the list", `const e = field(section("Start a run"), "Workflow"); if (!e || ![...e.options].some((o) => o.value === "gate-313")) return false; set(e, "gate-313"); return true;`);
  await type("Start a run", "Task", task);
  await press("Start a run", "Start run");
}

/**
 * Says yes to the held step of the newest run, and again while it stays held: the host refuses a
 * resume while the process that stopped on the hold is still winding down.
 */
const approve = () =>
  when("the held step approved", `const card = cards()[0];
    if (!card) return false;
    const e = [...card.querySelectorAll("button")].find((x) => /^Approve .+ once$/.test(x.textContent.trim()));
    if (!e) return !card.querySelector("h3").textContent.includes("waiting");
    if (!e.disabled) e.click();
    return false;`);

const heading = (n, state) =>
  when(`run ${n} ${state}`, `return cards().length > a && cards()[a].querySelector("h3").textContent.includes(b);`, n, state);

test("exit_gate_313: author, launch, watch, approve, cancel and reopen against the real host", { timeout: 240_000 }, async () => {
  await go("Workflow");
  await press("Workflow", "New");
  await type("Workflow", "Name", "gate-313");
  await type("Workflow", "Agent", "explore");
  await type("Workflow", "Runtime", "cli.codex");
  await type("Workflow", "Prompt", "review {{input}}");
  await when("the approval box", `const set_ = [...section("Workflow").querySelectorAll("fieldset")].find((f) => f.querySelector("legend")?.textContent === "Hold for a person's yes");
    const box = set_ && [...set_.querySelectorAll("label")].find((l) => l.textContent.trim() === "repo_read")?.querySelector("input");
    if (!box) return false; box.click(); return true;`);
  await press("Workflow", "Review changes");
  await press("Workflow", "Write file");
  await when("the file written", `return section("Workflow").textContent.includes("Saved gate-313.");`);

  await go("Providers");
  await start("the diff");
  await heading(0, "waiting");
  await when("the first process gone", `return section("Start a run").textContent.includes("ended with exit code 0");`);
  await approve();
  await heading(0, "completed");

  // The step left a trace; the list rereads when it takes focus.
  await when("the extension's run", `const s = document.querySelector('select[aria-label="Recorded runs"]'); s.blur(); s.focus();
    const o = [...s.options].find((o) => o.value && o.value !== "run-delegation");
    if (!o) return false; set(s, o.value); return true;`);
  const opened = await page(`return document.querySelector('select[aria-label="Recorded runs"]').value;`);
  await go("Run");
  // A one message Codex turn names no agent, so what fills is the run's own count of events.
  await when("events in the run", `const dt = [...section("Run").querySelectorAll('[data-testid="inspector"] dt')].find((e) => e.textContent === "events");
    return Number(dt?.nextElementSibling?.textContent) > 0;`);
  await go("Trace");
  await when("rows in the timeline", `return section("Trace").querySelectorAll('[role="row"]').length > 1;`);

  await go("Providers");
  await start("a slow one");
  await when("a second run", `return cards().length === 2;`);
  await approve();
  await when("the second run going", `return cards()[0].textContent.includes("running from this app");`);
  await when("its cancel", `const e = button(cards()[0], "Cancel"); if (!e) return false; e.click(); return true;`);
  await heading(0, "cancelled");

  await page("location.reload();");
  await when("the app again", `return document.querySelector('select[aria-label="Recorded runs"]')?.value === a;`, opened);
  await go("Providers");
  await heading(1, "completed");
  await heading(0, "cancelled");
});
