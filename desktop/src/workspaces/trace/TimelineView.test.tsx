// @vitest-environment jsdom
// #311: the timeline over a long run. jsdom has no layout, so the viewport's size is given to it;
// what is checked is how many rows are mounted, what is asked of the bridge and what selection does.
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Command } from "../../../../crates/busfactory-bridge/bindings/Command";
import type { RowDto } from "../../../../crates/busfactory-bridge/bindings/RowDto";
import type { SpanDto } from "../../../../crates/busfactory-bridge/bindings/SpanDto";
import type { Invoke } from "../../../../crates/busfactory-bridge/ts/bridge";
import type { Graph } from "../../data/graph";
import { driver } from "../run/testNodes";
import { TraceContext, type Selection, type TraceState } from "./context";
import { InspectorView } from "./InspectorView";
import { TimelineView } from "./TimelineView";

const HEIGHT = 260;
const NOT_REPORTED = "not reported (unknown)";

beforeAll(() => {
  Object.assign(globalThis, {
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  });
  // The virtualiser reads the client size of its scroll box.
  const size = { clientHeight: { get: () => HEIGHT }, clientWidth: { get: () => 800 } };
  Object.defineProperties(HTMLElement.prototype, { ...size, offsetHeight: size.clientHeight, offsetWidth: size.clientWidth });
  Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
    get(this: HTMLElement) {
      return parseFloat((this.firstElementChild as HTMLElement | null)?.style.height || "0");
    },
  });
  Object.assign(HTMLElement.prototype, {
    scrollTo(this: HTMLElement, o: ScrollToOptions) {
      this.scrollTop = o.top ?? 0;
      this.dispatchEvent(new Event("scroll"));
    },
  });
});

const row = (i: number, driverId: string, over: Partial<RowDto> = {}): RowDto => ({
  event: {
    event_id: `0190-${String(i).padStart(6, "0")}`,
    position: i + 1,
    observed_at: "2026-12-08T00:00:00.000Z",
    occurred_at: null,
    kind: "message_chunk",
    origin: "cli_stream",
    visibility: "observed",
    attempt_id: "att",
    driver_id: driverId,
    parent_driver_id: null,
    parent_tool_use_id: null,
    tool_use_id: null,
    corroborates: null,
  },
  note: "",
  failed: false,
  artifact: null,
  has_transcript: false,
  ...over,
});
const run = Array.from({ length: 100_000 }, (_, i) => row(i, i % 2 ? "child-1" : "lead-1"));
run[99_999] = row(99_999, "child-1", { artifact: "report.md" });

const span = (kind: SpanDto["kind"], driverId: string, label: string, over: Partial<SpanDto> = {}): SpanDto => ({
  kind, attempt_id: "att", driver_id: driverId, tool_use_id: null, event_id: "0190-000000", depth: 0, label, status: "completed",
  failed: false, start_ms: 0, end_ms: 400, duration: "0.400 s", children: 0, collapsed: false, ...over,
});

let asked: Command[] = [];
const invoke: Invoke = async (json) => {
  const command = JSON.parse(json).command as Command;
  asked.push(command);
  const ok = (reply: unknown) => JSON.stringify({ status: "ok", reply });
  if (command.cmd === "rows") {
    const mine = command.filter.driver_id ? run.filter((r) => r.event.driver_id === command.filter.driver_id) : run;
    const offset = command.offset ?? 0;
    return ok({ kind: "rows", total: run.length, matched: mine.length, offset, rows: mine.slice(offset, offset + (command.limit ?? 200)) });
  }
  if (command.cmd === "spans")
    return ok({
      kind: "spans", total: 3, offset: command.offset, run_ms: 1000, reveal: command.reveal ? 1 : null,
      spans: [span("driver", "lead-1", "lead", { children: 2 }), span("driver", "child-1", "driver", { depth: 1, start_ms: 100, end_ms: 500 }), span("tool", "child-1", "Read", { depth: 2, failed: true, status: "failed" })],
    });
  if (command.cmd === "metrics")
    return ok({ kind: "metrics", metrics: { duration: "unknown", status: null, tools: 0, tools_failed: 0, retries: NOT_REPORTED, usage: [{ name: "cost", text: NOT_REPORTED, quality: null, source: null }] } });
  if (command.cmd === "transcript")
    return ok({ kind: "transcript", transcript: { event_id: command.event_id, origin: "hook", visibility: "observed", offset: command.offset, total_lines: 450, lines: ["key [redacted:pattern:jwt] <img src=x>", "needle here"], note: null } });
  return JSON.stringify({ status: "error", error: { code: "bad_request", message: command.cmd } });
};

const graph: Graph = {
  schema_version: 1, run: "r", next: "e", journey_id: "wf", events: run.length, drivers: 2, tools: 0, gaps: 0,
  attempts: [{ attempt_id: "att", status: null, requires_reconciliation: false }],
  nodes: new Map([driver("lead-1", null), driver("child-1", "lead-1")].map((n) => [`att/${n.driver_id}`, n])),
  levels: "", parent_unavailable: "",
};

const artifact = vi.fn<NonNullable<TraceState["artifact"]>>(async () => {});
let pickOutside: (s: Selection | null) => void;
function Harness({ events = graph.events }: { events?: number }) {
  const [selection, select] = useState<Selection | null>(null);
  pickOutside = select;
  return (
    <TraceContext.Provider value={{ run: "r", invoke, graph: { ...graph, events }, selection, select, artifact }}>
      <TimelineView />
      <InspectorView />
    </TraceContext.Provider>
  );
}

const rows = () => within(screen.getByRole("grid", { name: "Timeline of normalised events" })).queryAllByRole("row");
const count = () => within(screen.getByRole("grid").parentElement!).getAllByRole("status")[0];

beforeEach(() => {
  asked = [];
  artifact.mockClear();
});

describe("timeline over a long run", () => {
  it("mounts only the rows near the viewport and asks only for those pages", async () => {
    render(<Harness />);
    await waitFor(() => expect(count()).toHaveTextContent("100000 events"));
    await waitFor(() => expect(rows()[rows().length - 1]).toHaveAttribute("aria-rowindex", "100000"));
    expect(rows().length).toBeLessThan(40);
    const asksFor = asked.flatMap((c) => (c.cmd === "rows" ? [[c.offset, c.limit]] : []));
    expect(asksFor.every(([, limit]) => limit === 200)).toBe(true);
    expect(asksFor.length).toBeLessThan(8);
  });

  it("keeps following the tail when a scroll is reported after the run has grown (#316)", async () => {
    const view = render(<Harness />);
    const last = () => rows()[rows().length - 1];
    await waitFor(() => expect(last()).toHaveAttribute("aria-rowindex", "100000"));
    const grid = screen.getByRole("grid");
    const grow = async (by: number) => {
      for (let i = 0; i < by; i++) run.push(row(run.length, "lead-1"));
      view.rerender(<Harness events={run.length} />);
      await waitFor(() => expect(count()).toHaveTextContent(`${run.length} events`));
    };
    try {
      // A webview delivers the event of our own scroll a frame late, when more rows are already in:
      // the box has not moved up, it is just no longer at the end.
      (grid.firstElementChild as HTMLElement).style.height = `${grid.scrollHeight + 2000}px`;
      fireEvent.scroll(grid);
      await grow(300);
      await waitFor(() => expect(last()).toHaveAttribute("aria-rowindex", "100300"));
      // Scrolling up is the reader leaving the tail, and the list stays put.
      grid.scrollTop -= 1000;
      fireEvent.scroll(grid);
      await grow(300);
      expect(last()).not.toHaveAttribute("aria-rowindex", "100600");
    } finally {
      run.length = 100_000;
    }
  });

  it("narrows to a driver picked elsewhere, and a row picked here leaves the list alone", async () => {
    const user = userEvent.setup();
    render(<Harness />);
    await waitFor(() => expect(count()).toHaveTextContent("100000 events"));
    act(() => pickOutside({ kind: "driver", key: "att/child-1" }));
    await waitFor(() => expect(count()).toHaveTextContent("50000 events of 100000"));
    const shown = await screen.findAllByRole("row");
    await waitFor(() => expect(screen.getAllByRole("row").every((r) => r.getAttribute("aria-selected") === "true")).toBe(true));
    expect(shown.length).toBeLessThan(40);
    await user.click(screen.getAllByRole("row")[0]);
    expect(count()).toHaveTextContent("50000 events of 100000");
    expect(await screen.findByRole("region", { name: "Event" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /only, show all/ }));
    await waitFor(() => expect(count()).toHaveTextContent("100000 events"));
  });

  it("sends the search and the filters to Rust", async () => {
    const user = userEvent.setup();
    render(<Harness />);
    await user.type(screen.getByRole("searchbox", { name: "Search events" }), "Read");
    await user.selectOptions(screen.getByRole("combobox", { name: "Event kind" }), "tool_failed");
    await user.click(screen.getByRole("checkbox", { name: "failures only" }));
    await waitFor(() => expect(asked[asked.length - 1]).toMatchObject({ cmd: "rows", filter: { search: "Read", kind: "tool_failed", failures: true } }));
  });

  it("opens an artifact only after a yes, by event id", async () => {
    const user = userEvent.setup();
    render(<Harness />);
    await user.click(await screen.findByRole("button", { name: "Reveal" }));
    expect(artifact).toHaveBeenLastCalledWith("0190-099999", "reveal");
    await user.click(screen.getByRole("button", { name: "Open" }));
    expect(artifact).toHaveBeenCalledTimes(1);
    await user.click(screen.getByRole("button", { name: "Yes, open" }));
    expect(artifact).toHaveBeenLastCalledWith("0190-099999", "open");
  });

  it("shows a redacted transcript as text, a page at a time, and copies the event id", async () => {
    const user = userEvent.setup();
    const write = vi.fn(async () => {});
    render(<Harness />);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: write } });
    act(() => pickOutside({ kind: "driver", key: "att/child-1", event: "0190-000001" }));
    const text = await screen.findByLabelText("Transcript");
    expect(text.textContent).toContain("<img src=x>");
    expect(text.querySelector("img")).toBeNull();
    expect(text.querySelector("mark[data-redacted='true']")).toHaveTextContent("[redacted:pattern:jwt]");
    await user.type(screen.getByRole("searchbox", { name: "Find in transcript" }), "needle");
    expect(text.querySelector("mark[data-redacted='false']")).toHaveTextContent("needle");
    await user.click(screen.getByRole("button", { name: "Later lines" }));
    await waitFor(() => expect(asked[asked.length - 1]).toMatchObject({ cmd: "transcript", offset: 200 }));
    await user.click(screen.getByRole("button", { name: "Copy event id" }));
    expect(write).toHaveBeenCalledWith("0190-000001");
  });

  it("labels missing numbers with the stored text", async () => {
    render(<Harness />);
    act(() => pickOutside({ kind: "driver", key: "att/child-1" }));
    const metrics = await screen.findByRole("region", { name: "Driver metrics" });
    await waitFor(() => expect(within(metrics).getAllByText(NOT_REPORTED)).toHaveLength(2));
    expect(metrics.textContent).not.toMatch(/Unavailable|\$0/);
  });

  it("highlights the picked driver's bar in the waterfall and folds a subtree", async () => {
    const user = userEvent.setup();
    render(<Harness />);
    await user.click(screen.getByRole("button", { name: "Waterfall" }));
    const driver = await screen.findByRole("row", { name: "driver driver, completed, 0.400 s" });
    expect(driver.querySelector<HTMLElement>(".span__bar")!.style.left).toBe("10%");
    expect(driver.querySelector<HTMLElement>(".span__bar")!.style.width).toBe("40%");
    act(() => pickOutside({ kind: "driver", key: "att/child-1" }));
    expect(driver).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("row", { name: /^driver lead/ })).toHaveAttribute("aria-selected", "false");
    expect(screen.getByRole("row", { name: "tool Read, failed, 0.400 s" })).toHaveTextContent("(failed)");
    await user.click(screen.getByRole("button", { name: "Collapse lead" }));
    await waitFor(() => expect(asked[asked.length - 1]).toMatchObject({ cmd: "spans", collapsed: ["att/lead-1"] }));
  });
});
