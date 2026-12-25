// #310: what of a large run is on screen, and where. Counts only.
import { describe, expect, it } from "vitest";
import type { GraphDelta } from "../../../../crates/busfactory-bridge/bindings/GraphDelta";
import type { GraphNodeDto } from "../../../../crates/busfactory-bridge/bindings/GraphNodeDto";
import { applyDelta, keyOf } from "../../data/graph";
import { layout, NODE_H, NODE_W } from "./graph/layout";
import { FULL_VIEW, MAX_VISIBLE, visibleGraph } from "./graph/model";
import { driver } from "./testNodes";

/** A lead and `count - 1` drivers, each delegated by driver (i - 1) / fan. */
function run(count: number, fan: number) {
  const id = (i: number) => `a${i}`;
  const nodes = Array.from({ length: count }, (_, i) => driver(id(i), i === 0 ? null : id(Math.floor((i - 1) / fan))));
  return new Map(nodes.map((n) => [keyOf(n.attempt_id, n.driver_id), n]));
}
const ids = (v: ReturnType<typeof visibleGraph>) => v.shown.map((s) => s.node.driver_id);

describe("visible graph", () => {
  it.each([
    [50, 50],
    [500, 500],
    [500, 4],
  ])("holds at most the cap of %i drivers with fan-out %i and says how many it left out", (count, fan) => {
    const v = visibleGraph(run(count, fan), FULL_VIEW);
    expect(v.shown.length).toBe(Math.min(count, MAX_VISIBLE));
    expect(v.hidden).toBe(count - v.shown.length);
    const on = new Set(v.shown.map((s) => s.key));
    expect(v.shown.filter((s) => s.parent === null)).toHaveLength(1);
    expect(v.shown.every((s) => s.parent === null || on.has(s.parent))).toBe(true);
  });

  it("collapses and expands a subtree", () => {
    const nodes = run(13, 3);
    const v = visibleGraph(nodes, { ...FULL_VIEW, collapsed: new Set(["att/a1"]) });
    expect(ids(v)).not.toContain("a4");
    expect(ids(v)).toContain("a1");
    expect(v.shown.find((s) => s.node.driver_id === "a1")).toMatchObject({ collapsed: true, children: 3 });
    expect(v.hidden).toBe(3);
    expect(visibleGraph(nodes, FULL_VIEW).shown).toHaveLength(13);
  });

  it("focuses one subtree", () => {
    expect(ids(visibleGraph(run(13, 3), { ...FULL_VIEW, focus: "att/a1" }))).toEqual(["a1", "a4", "a5", "a6"]);
  });

  it("finds a driver the cap or a collapsed parent hid, with the path to it", () => {
    const nodes = run(500, 500);
    const v = visibleGraph(nodes, { ...FULL_VIEW, search: "driver-a499" });
    expect(ids(v)).toEqual(["a0", "a499"]);
    expect(v.shown.map((s) => s.match)).toEqual([false, true]);
    const deep = visibleGraph(run(13, 3), { ...FULL_VIEW, search: "a12", collapsed: new Set(["att/a0"]) });
    expect(ids(deep)).toEqual(["a0", "a3", "a12"]);
  });

  it("filters by evidence level and by failure", () => {
    const nodes = run(4, 3);
    nodes.set("att/a2", driver("a2", "a0", { level: "inferred" }));
    nodes.set("att/a3", driver("a3", "a0", { tools: 2, tools_failed: 1 }));
    expect(ids(visibleGraph(nodes, { ...FULL_VIEW, level: "inferred" }))).toEqual(["a0", "a2"]);
    expect(ids(visibleGraph(nodes, { ...FULL_VIEW, status: "failed" }))).toEqual(["a0", "a3"]);
  });

  it("shows a driver with no known parent as its own root and survives a parent cycle", () => {
    const nodes = new Map<string, GraphNodeDto>([
      ["att/a", driver("a", null)],
      ["att/b", driver("b", null, { role: "driver", level: "unavailable" })],
      ["att/c", driver("c", "d")],
      ["att/d", driver("d", "c")],
    ]);
    expect(ids(visibleGraph(nodes, FULL_VIEW))).toEqual(["a", "b"]);
  });
});

describe("layout", () => {
  it.each([500, 4, 1])("places every shown driver without overlap at fan-out %i", (fan) => {
    const { shown } = visibleGraph(run(200, fan), FULL_VIEW);
    const at = [...layout(shown).values()];
    expect(at).toHaveLength(shown.length);
    for (let i = 0; i < at.length; i++)
      for (let j = i + 1; j < at.length; j++)
        expect(Math.abs(at[i].x - at[j].x) >= NODE_W || Math.abs(at[i].y - at[j].y) >= NODE_H).toBe(true);
  });
});

describe("deltas", () => {
  const delta = (nodes: GraphNodeDto[], events: number): GraphDelta => ({
    schema_version: 1,
    run: "r",
    after: null,
    next: `e${events}`,
    more: false,
    journey_id: null,
    events,
    drivers: 2,
    tools: 0,
    gaps: 0,
    attempts: [],
    nodes,
    levels: "levels",
    parent_unavailable: "parent unavailable",
  });

  it("keeps the object of every node that did not change", () => {
    const first = applyDelta(null, delta([driver("a", null), driver("b", "a")], 2));
    const second = applyDelta(first, delta([driver("b", "a", { status: "completed" })], 3));
    expect(second.nodes.get("att/a")).toBe(first.nodes.get("att/a"));
    expect(second.nodes.get("att/b")?.status).toBe("completed");
    expect(applyDelta(second, delta([], 3))).toBe(second);
    // New events that touch no driver move the counts without a new node map.
    expect(applyDelta(second, delta([], 4)).nodes).toBe(second.nodes);
  });
});
