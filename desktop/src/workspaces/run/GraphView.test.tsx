// @vitest-environment jsdom
// #310: the graph and its inspector over a run the bridge is still adding to. jsdom has no layout,
// so this checks what is there and what the controls do, not where it is drawn.
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeAll, describe, expect, it } from "vitest";
import type { Invoke } from "../../../../crates/aibus-bridge/ts/bridge";
import type { Graph } from "../../data/graph";
import { TraceContext, type Selection } from "../trace/context";
import { InspectorView } from "../trace/InspectorView";
import { GraphView } from "./graph/GraphView";
import { agent } from "./testNodes";

// What React Flow's testing guide asks of jsdom.
beforeAll(() => {
  class Observer {
    constructor(private cb: ResizeObserverCallback) {}
    observe(target: Element) {
      this.cb([{ target } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  }
  class Matrix {
    m22 = 1;
  }
  Object.assign(globalThis, { ResizeObserver: Observer, DOMMatrixReadOnly: Matrix });
  Object.defineProperties(HTMLElement.prototype, { offsetHeight: { get: () => 600 }, offsetWidth: { get: () => 800 } });
  Object.assign(SVGElement.prototype, { getBBox: () => ({ x: 0, y: 0, width: 0, height: 0 }) });
});

const PARENT_UNAVAILABLE = "parent unavailable: nothing in the trace says who delegated";
const graphOf = (nodes: ReturnType<typeof agent>[]): Graph => ({
  schema_version: 1,
  run: "r",
  next: "e",
  workflow_run_id: "wf",
  events: nodes.length,
  agents: nodes.length,
  tools: 0,
  gaps: 0,
  attempts: [{ attempt_id: "att", status: null, requires_reconciliation: false }],
  nodes: new Map(nodes.map((n) => [`att/${n.agent_id}`, n])),
  levels: "levels: observed = a native event",
  parent_unavailable: PARENT_UNAVAILABLE,
});

const invoke: Invoke = async (json) => {
  const { command } = JSON.parse(json);
  const source = (event_id: string) => ({ event_id, visibility: "observed", origin: "cli_stream" });
  return JSON.stringify({
    status: "ok",
    reply: {
      kind: "edge",
      edge: { attempt_id: "att", parent: "lead-1", child: command.child, via_tool_use_id: "tu", level: "correlated", cross_checked: true, sources: command.child === "lost" ? [] : [source("0190-aaaa"), source("0190-bbbb")] },
      total_sources: command.child === "lost" ? 0 : 2,
    },
  });
};

const lead = agent("lead-1", null);
const child = agent("child-1", "lead-1", { level: "correlated", cross_checked: true });
const guess = agent("child-2", "lead-1", { level: "inferred" });
const lost = agent("lost", null, { role: "stray", level: "unavailable" });

function Harness({ nodes }: { nodes: ReturnType<typeof agent>[] }) {
  const [selection, select] = useState<Selection | null>(null);
  return (
    <TraceContext.Provider value={{ run: "r", invoke, graph: graphOf(nodes), events: [], selection, select }}>
      <GraphView />
      <InspectorView />
    </TraceContext.Provider>
  );
}

const agents = () => screen.queryAllByRole("button", { name: /^Agent / }).map((b) => b.getAttribute("aria-label"));

describe("run graph", () => {
  it("adds agents and their transitions as the run goes on, keeping the selection", async () => {
    const user = userEvent.setup();
    const view = render(<Harness nodes={[lead]} />);
    await user.click(screen.getByRole("button", { name: "Agent lead, running" }));
    await act(async () => view.rerender(<Harness nodes={[lead, child]} />));
    expect(agents()).toEqual(["Agent lead, running", "Agent worker-child-1, running"]);
    await act(async () => view.rerender(<Harness nodes={[lead, { ...child, status: "completed", ended_at: "2026-12-08T00:00:02.000Z" }]} />));
    expect(screen.getByRole("button", { name: "Agent worker-child-1, completed" })).toHaveTextContent("2.0 s");
    expect(screen.getByRole("button", { name: "Agent lead, running" })).toHaveAttribute("aria-pressed", "true");
    expect(within(screen.getByTestId("inspector")).getByRole("heading", { name: "Agent lead" })).toBeInTheDocument();
  });

  it("lists the supporting event ids of a selected edge", async () => {
    const user = userEvent.setup();
    render(<Harness nodes={[lead, child]} />);
    await user.click(screen.getByRole("button", { name: "Agent worker-child-1, running" }));
    const ids = await screen.findByRole("list", { name: "Supporting event ids" });
    expect(within(ids).getAllByRole("listitem").map((li) => li.textContent)).toEqual(["0190-aaaa observed/cli_stream", "0190-bbbb observed/cli_stream"]);
  });

  it("says in words that evidence is unavailable when it is", async () => {
    const user = userEvent.setup();
    render(<Harness nodes={[lead, lost]} />);
    await user.click(screen.getByRole("button", { name: "parent unavailable" }));
    expect(screen.getByText(PARENT_UNAVAILABLE)).toBeInTheDocument();
    expect(await screen.findByText("Evidence unavailable.")).toBeInTheDocument();
  });

  it("collapses, searches and focuses from the keyboard", async () => {
    const user = userEvent.setup();
    render(<Harness nodes={[lead, child, guess]} />);
    screen.getByRole("button", { name: "Collapse the 2 children of lead" }).focus();
    await user.keyboard("{Enter}");
    expect(agents()).toEqual(["Agent lead, running"]);
    expect(screen.getByRole("status")).toHaveTextContent("1 of 3 agents shown, 2 not shown");
    await user.type(screen.getByRole("searchbox", { name: "Search agents" }), "child-2");
    expect(agents()).toEqual(["Agent lead, running", "Agent worker-child-2, running"]);
    await user.clear(screen.getByRole("searchbox", { name: "Search agents" }));
    await user.click(screen.getByRole("button", { name: "Expand the 2 children of lead" }));
    await user.click(screen.getByRole("button", { name: "Agent worker-child-1, running" }));
    await user.click(screen.getByRole("button", { name: "Focus subtree" }));
    expect(agents()).toEqual(["Agent worker-child-1, running"]);
  });
});
