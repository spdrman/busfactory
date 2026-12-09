// #309: what an edit in the designer does to a draft. Routes and parents follow their steps.
import { describe, expect, it } from "vitest";
import { addStep, chain, connect, keys, moveStep, newDraft, removeStep, setStep } from "./designer";
import { layout } from "./layout";

const three = () => setStep(setStep(addStep(addStep(newDraft("explore"), "general"), "general"), 1, { id: "build" }), 2, { id: "check" });

describe("designer draft", () => {
  it("names steps as the file does", () => {
    expect(keys(addStep(addStep(newDraft("explore"), "general"), "general").steps)).toEqual(["explore", "general#2", "general#3"]);
    expect(keys(three().steps)).toEqual(["explore", "build", "check"]);
  });

  it("writes the chain out as routes with the first route, and bounds a route back", () => {
    const draft = connect(three(), "check", "build");
    expect(draft.routes.map((r) => [r.from, r.to, r.max_iterations])).toEqual([
      ["explore", "build", null],
      ["build", "check", null],
      ["check", "build", 1],
    ]);
    expect(connect(draft, "check", "build").routes).toHaveLength(3);
  });

  it("carries routes and parents along a rename and drops them with a removed step", () => {
    let draft = setStep(connect(three(), "check", "build"), 2, { parent: "build" });
    draft = setStep(draft, 1, { id: "make" });
    expect(draft.routes.map((r) => `${r.from}>${r.to}`)).toEqual(["explore>make", "make>check", "check>make"]);
    expect(draft.steps[2].parent).toBe("make");
    draft = removeStep(draft, 1);
    expect(draft.routes).toEqual([]);
    expect(draft.steps[1].parent).toBeNull();
  });

  it("reorders a chain", () => {
    expect(chain(moveStep(three(), 2, -1))).toEqual([
      ["explore", "check"],
      ["check", "build"],
    ]);
  });

  it("lays the chain out downwards and keeps a position set by hand", () => {
    const [a, b, c] = layout(setStep(three(), 2, { position: { x: 7, y: 9 } }));
    expect(b.y).toBeGreaterThan(a.y);
    expect(c).toEqual({ x: 7, y: 9 });
  });
});
