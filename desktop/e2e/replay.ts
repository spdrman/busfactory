// Stands in for the Tauri host: `window.__TAURI_INTERNALS__.invoke` answers from
// recordings/session.json, which src-tauri/tests/recordings_313.rs produces and checks for drift.
// A spec moves a run forward (`stage`) or breaks the host (`fail`) to act out what a live one does.
import { test as base, expect } from "@playwright/test";
import session from "./recordings/session.json" with { type: "json" };

type Exchange = { source: string; command: Record<string, unknown>; response: unknown };

export const REPLAY_RUN = session.replay.run;

const key = (source: unknown, c: Record<string, unknown>) =>
  [source, c.cmd, c.run ?? "", c.after ?? "", c.attempt_id ?? "", c.child ?? c.agent_id ?? "", c.event_id ?? "", c.offset ?? "", c.at ?? "", c.a ?? "", c.b ?? ""].join("|");

export const HELD_DESIGNS = session.held;

/** JSON with its object keys in order, so two spellings of one request match. */
const canonical = (v: unknown): string =>
  JSON.stringify(v, (_, x) => (x && typeof x === "object" && !Array.isArray(x) ? Object.fromEntries(Object.entries(x).sort()) : x));

export class Recorded {
  /** The designer exchanges in use: authoring one workflow, or the exit gate's held one. */
  designs: { command: object; saved: boolean; response: unknown }[] = session.designer;
  /** How many of the recorded start, resume and cancel calls the app has made. */
  controlled = 0;
  /** Set once the designer has written its file: it answers from then on as after the save. */
  saved = false;
  /** How far `run-live` has got: 0, 1 or 2. */
  stage = 0;
  /** While set, every call is refused with this text, as a host that went away would. */
  fail: string | null = null;
  /** Set to answer one run's next cursor with `cursor_unknown`, as a replaced trace would. */
  replaced: string | null = null;
  /** Every command the app invoked, and the bridge requests nothing was recorded for. */
  readonly invoked: string[] = [];
  readonly misses: string[] = [];

  /** The recorded id of the `nth` run the controls started. */
  readonly runId = (nth: 0 | 1) => (session.controls.calls[nth * 2 + 1].args as { run: string }).run;

  answer(cmd: string, args: { source?: string; request?: string; [key: string]: unknown }): unknown {
    this.invoked.push(cmd);
    if (this.fail !== null) throw new Error(this.fail);
    if (cmd === "fixture_start") return session.replay;
    if (cmd === "designer") return this.design(JSON.parse(args.request!).command);
    const { providers, views, calls } = session.controls;
    if (cmd === "provider_overview") return providers;
    if (cmd === "run_overview") return views[this.controlled];
    if (cmd === "workflow_start" || cmd === "workflow_resume" || cmd === "run_cancel") {
      // The host took exactly this call when the recording was made, in this order.
      const next = calls[this.controlled];
      if (next?.cmd === cmd && canonical(next.args) === canonical(args)) {
        this.controlled += 1;
        return null;
      }
      const wanted = `${cmd} ${canonical(args)}`;
      this.misses.push(wanted);
      throw new Error(`nothing recorded for ${wanted}`);
    }
    if (cmd !== "bridge") throw new Error(`${cmd} is not a command of this host`);
    const command = JSON.parse(args.request!).command as Record<string, unknown>;
    if (this.replaced !== null && command.run === this.replaced && command.after) {
      this.replaced = null;
      return JSON.stringify({ status: "error", error: { code: "cursor_unknown", message: "the trace was replaced" } });
    }
    const wanted = key(args.source, command);
    for (let s = this.stage; s >= 0; s--) {
      const found = (session.stages[s] as Exchange[]).find((e) => key(e.source, e.command) === wanted);
      if (found) return JSON.stringify(found.response);
    }
    this.misses.push(wanted);
    return this.miss(wanted);
  }

  private design(command: { op: string }): string {
    const wanted = canonical(command);
    const all = this.designs.filter((e) => canonical(e.command) === wanted);
    const found = all.find((e) => e.saved === this.saved) ?? all[0];
    if (!found) {
      this.misses.push(wanted);
      return this.miss(wanted);
    }
    if (command.op === "save") this.saved = true;
    return JSON.stringify(found.response);
  }

  private miss(wanted: string): string {
    this.misses.push(wanted);
    return JSON.stringify({ status: "error", error: { code: "bad_request", message: `nothing recorded for ${wanted}` } });
  }
}

export const test = base.extend<{ host: Recorded }>({
  host: [
    async ({ page }, use) => {
      const host = new Recorded();
      const errors: string[] = [];
      // WebKit reports a resize observer that settles a frame late as an error; nothing is wrong.
      page.on("pageerror", (e) => String(e).includes("ResizeObserver loop") || errors.push(String(e)));
      await page.exposeFunction("__bfInvoke", (cmd: string, args: { source?: string; request?: string }) => host.answer(cmd, args ?? {}));
      await page.addInitScript(() => {
        const w = window as unknown as { __bfInvoke: (c: string, a: unknown) => Promise<unknown>; __TAURI_INTERNALS__: unknown };
        w.__TAURI_INTERNALS__ = { invoke: (cmd: string, args: unknown) => w.__bfInvoke(cmd, args), transformCallback: () => 0 };
      });
      await use(host);
      expect(host.misses, "requests with nothing recorded").toEqual([]);
      expect(errors, "uncaught errors in the page").toEqual([]);
    },
    { auto: true },
  ],
});
export { expect };
