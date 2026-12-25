// @vitest-environment jsdom
// #314: playback asks the bridge for cursors and nothing else, step and scrub move the cursor, and
// play follows the frames the bridge hands out until the end.
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeAll, describe, expect, it, vi } from "vitest";
import type { Command } from "../../../../crates/busfactory-bridge/bindings/Command";
import type { ReplayDto } from "../../../../crates/busfactory-bridge/bindings/ReplayDto";
import type { Invoke } from "../../../../crates/busfactory-bridge/ts/bridge";
import { ReplayView } from "./ReplayView";

beforeAll(() => {
  Object.assign(globalThis, {
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  });
});

const TOTAL = 10;

const dto = (cursor: number): ReplayDto => ({
  cursor,
  total: TOTAL,
  next_cursor: cursor < TOTAL ? Math.min(TOTAL, cursor + 4) : null,
  wait_ms: cursor < TOTAL ? 100 : 0,
  at_ms: cursor * 1000,
  run_ms: (TOTAL - 1) * 1000,
  rows: [],
  graph: { schema_version: 1, run: "r", after: null, next: null, more: false, journey_id: null, events: cursor, drivers: 0, tools: 0, gaps: 0, attempts: [], nodes: [], levels: "", parent_unavailable: "" },
  provenance: [{ name: "route_version", a: { text: "no journey-manifest.json next to the trace", missing: true }, b: null, change: null, verdict: null }],
  note: "Recorded replay: this shows what was recorded and runs no model and no tool.",
});

function bridge() {
  const asked: Command[] = [];
  const invoke: Invoke = async (json) => {
    const { command } = JSON.parse(json) as { command: Command };
    asked.push(command);
    if (command.cmd !== "replay") throw new Error(`unexpected ${command.cmd}`);
    return JSON.stringify({ status: "ok", reply: { kind: "replay", replay: dto(command.at ?? TOTAL) } });
  };
  return { asked, invoke };
}

const shown = (n: number) => screen.findByText(new RegExp(`event ${n} of ${TOTAL},`));

describe("replay", () => {
  it("opens at the end, says it runs nothing and names what is missing", async () => {
    const { asked, invoke } = bridge();
    render(<ReplayView run="r" invoke={invoke} />);
    await shown(10);
    expect(screen.getByText(/runs no model and no tool/)).toBeInTheDocument();
    expect(screen.getByText("missing: no journey-manifest.json next to the trace")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Step forward" })).toBeDisabled();
    expect(asked).toEqual([{ cmd: "replay", run: "r", at: null, speed: 1 }]);
  });

  it("steps and scrubs", async () => {
    const user = userEvent.setup();
    const { asked, invoke } = bridge();
    render(<ReplayView run="r" invoke={invoke} />);
    await shown(10);
    await user.click(screen.getByRole("button", { name: "Step back" }));
    await shown(9);
    await user.click(screen.getByRole("button", { name: "Step back" }));
    await shown(8);
    await user.click(screen.getByRole("button", { name: "Step forward" }));
    await shown(9);
    expect(asked.map((c) => (c.cmd === "replay" ? c.at : c.cmd))).toEqual([null, 9, 8, 9]);
  });

  it("plays from the start to the end by the bridge's frames, and pauses", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: false });
    const { asked, invoke } = bridge();
    const flush = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
    render(<ReplayView run="r" invoke={invoke} />);
    await flush(0);
    const press = (name: string) => act(async () => screen.getByRole("button", { name }).click());
    await press("Play");
    await flush(0);
    await flush(100);
    await press("Pause");
    const paused = asked.length;
    await flush(1000);
    expect(asked.length).toBe(paused);
    await press("Play");
    for (let i = 0; i < 6; i++) await flush(100);
    expect(asked.map((c) => (c.cmd === "replay" ? c.at : c.cmd))).toEqual([null, 0, 4, 8, 10]);
    expect(screen.getByRole("button", { name: "Play" })).toBeInTheDocument();
    vi.useRealTimers();
  });
});
