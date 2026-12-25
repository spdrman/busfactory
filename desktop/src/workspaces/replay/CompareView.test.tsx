// @vitest-environment jsdom
// #314: the comparison shows a missing number as missing, beside a real zero.
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import type { ComparisonDto } from "../../../../crates/busfactory-bridge/bindings/ComparisonDto";
import type { RunDto } from "../../../../crates/busfactory-bridge/bindings/RunDto";
import type { Invoke } from "../../../../crates/busfactory-bridge/ts/bridge";
import { CompareView } from "./CompareView";

const run = (id: string): RunDto => ({ id, state: "completed", provider: null, last_seen: null, events: 1, attempts: 1, drivers: 1, tools: 0, edges: [0, 0, 0, 0], gaps: 0, error: null });

const comparison: ComparisonDto = {
  a: "one",
  b: "two",
  verdict: "comparability unknown: model not known for both runs",
  claim: "No evaluation result for either run.",
  sections: [
    {
      title: "Duration, tokens and cost",
      rows: [
        {
          name: "cost_usd",
          a: { text: "0 usd (reported, test)", missing: false },
          b: { text: "unknown (no cost in the trace)", missing: true },
          change: { text: "b is unknown (no cost in the trace)", missing: true },
          verdict: null,
        },
      ],
    },
  ],
  caveats: [],
};

describe("compare", () => {
  it("compares the two picked runs and keeps missing apart from zero", async () => {
    const user = userEvent.setup();
    const asked: unknown[] = [];
    const invoke: Invoke = async (json) => {
      asked.push(JSON.parse(json).command);
      return JSON.stringify({ status: "ok", reply: { kind: "compare", comparison } });
    };
    render(<CompareView runs={[run("one"), run("two")]} invoke={invoke} />);
    const go = screen.getByRole("button", { name: "Compare" });
    expect(go).toBeDisabled();
    await user.selectOptions(screen.getByLabelText("Run A"), "one");
    await user.selectOptions(screen.getByLabelText("Run B"), "two");
    await user.click(go);
    const table = await screen.findByRole("table", { name: "Duration, tokens and cost" });
    const cells = within(within(table).getByRole("row", { name: /cost_usd/ })).getAllByRole("cell");
    expect(cells.map((c) => [c.getAttribute("data-missing"), c.textContent])).toEqual([
      ["false", "0 usd (reported, test)"],
      ["true", "missing: unknown (no cost in the trace)"],
      ["true", "missing: b is unknown (no cost in the trace)"],
    ]);
    expect(asked).toEqual([{ cmd: "compare", a: "one", b: "two" }]);
    expect(screen.getByText(comparison.verdict)).toBeInTheDocument();
  });

  it("says why there is nothing to compare", () => {
    render(<CompareView runs={[]} invoke={null} />);
    expect(screen.getByText("No recorded runs")).toBeInTheDocument();
  });
});
