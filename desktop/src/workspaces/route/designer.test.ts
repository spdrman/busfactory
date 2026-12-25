// #309: what an edit in the designer does to a draft. Connections and parents follow their stops.
import { describe, expect, it } from "vitest";
import { addStop, chain, connect, keys, moveStop, newDraft, removeStop, setStop } from "./designer";
import { layout } from "./layout";

const three = () => setStop(setStop(addStop(addStop(newDraft("explore"), "general"), "general"), 1, { id: "build" }), 2, { id: "check" });

describe("designer draft", () => {
  it("names stops as the file does", () => {
    expect(keys(addStop(addStop(newDraft("explore"), "general"), "general").stops)).toEqual(["explore", "general#2", "general#3"]);
    expect(keys(three().stops)).toEqual(["explore", "build", "check"]);
  });

  it("writes the chain out as connections with the first connection, and bounds a connection back", () => {
    const draft = connect(three(), "check", "build");
    expect(draft.connections.map((r) => [r.from, r.to, r.max_iterations])).toEqual([
      ["explore", "build", null],
      ["build", "check", null],
      ["check", "build", 1],
    ]);
    expect(connect(draft, "check", "build").connections).toHaveLength(3);
  });

  it("carries connections and parents along a rename and drops them with a removed stop", () => {
    let draft = setStop(connect(three(), "check", "build"), 2, { parent: "build" });
    draft = setStop(draft, 1, { id: "make" });
    expect(draft.connections.map((r) => `${r.from}>${r.to}`)).toEqual(["explore>make", "make>check", "check>make"]);
    expect(draft.stops[2].parent).toBe("make");
    draft = removeStop(draft, 1);
    expect(draft.connections).toEqual([]);
    expect(draft.stops[1].parent).toBeNull();
  });

  it("reorders a chain", () => {
    expect(chain(moveStop(three(), 2, -1))).toEqual([
      ["explore", "check"],
      ["check", "build"],
    ]);
  });

  it("lays the chain out downwards and keeps a position set by hand", () => {
    const [a, b, c] = layout(setStop(three(), 2, { position: { x: 7, y: 9 } }));
    expect(b.y).toBeGreaterThan(a.y);
    expect(c).toEqual({ x: 7, y: 9 });
  });
});
