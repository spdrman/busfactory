// @vitest-environment jsdom
// #315: each diagnostic shows its evidence, confidence and limits, rejecting one changes nothing,
// and trying one compares a candidate run against this one.
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { ComparisonDto } from "../../../../crates/busfactory-bridge/bindings/ComparisonDto";
import type { DiagnosticsDto } from "../../../../crates/busfactory-bridge/bindings/DiagnosticsDto";
import type { RunDto } from "../../../../crates/busfactory-bridge/bindings/RunDto";
import type { Invoke } from "../../../../crates/busfactory-bridge/ts/bridge";
import { DiagnosticsView } from "./DiagnosticsView";

const run = (id: string): RunDto => ({ id, state: "completed", provider: null, last_seen: null, events: 1, attempts: 1, drivers: 1, tools: 0, edges: [0, 0, 0, 0], gaps: 0, error: null });

const diagnostics: DiagnosticsDto = {
  run: "one",
  evaluation: "No evaluation result for this run.",
  note: "Nothing is changed or run.",
  total: 1,
  suggestions: [
    {
      id: "repeated_search:e7",
      title: "Repeated searches",
      observation: "lead made 3 Grep calls",
      suggestion: "try giving the driver the answer once",
      direction: "fewer tool calls",
      confidence: "Hypothesis. Only suggested by the events.",
      limitation: "The trace holds no tool input.",
      evidence_total: 3,
      evidence: [
        {
          event: { event_id: "e7", position: 7, observed_at: "", occurred_at: null, kind: "tool_started", origin: "cli_stream", visibility: "observed", attempt_id: "a", driver_id: "lead", parent_driver_id: null, parent_tool_use_id: null, tool_use_id: "g0", corroborates: null },
          note: "Grep",
          failed: false,
          artifact: null,
          has_transcript: false,
        },
      ],
    },
  ],
};

const comparison: ComparisonDto = { a: "one", b: "two", verdict: "comparability unknown", claim: "No evaluation result for either run.", sections: [], caveats: [] };

const bridge = (asked: { cmd: string }[]): Invoke => async (json) => {
  const command = JSON.parse(json).command;
  asked.push(command);
  const reply = command.cmd === "diagnose" ? { kind: "diagnostics", diagnostics } : { kind: "compare", comparison };
  return JSON.stringify({ status: "ok", reply });
};

describe("diagnostics", () => {
  it("shows evidence, confidence and limits, and jumps to the recorded event", async () => {
    const user = userEvent.setup();
    const show = vi.fn();
    const invoke = bridge([]);
    render(<DiagnosticsView run="one" invoke={invoke} runs={[run("one")]} recorded={invoke} show={show} />);
    expect(await screen.findByRole("heading", { name: "Repeated searches" })).toBeInTheDocument();
    for (const text of [diagnostics.evaluation, diagnostics.note, diagnostics.suggestions[0].confidence, diagnostics.suggestions[0].limitation])
      expect(screen.getByText(text, { exact: false })).toBeInTheDocument();
    expect(screen.getByText("1 of 3 events shown", { exact: false })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /event 7/ }));
    expect(show).toHaveBeenCalledWith(7);
  });

  it("rejects and restores without asking the bridge for anything", async () => {
    const user = userEvent.setup();
    const asked: { cmd: string }[] = [];
    const invoke = bridge(asked);
    render(<DiagnosticsView run="one" invoke={invoke} runs={[run("one")]} recorded={invoke} show={() => {}} />);
    await user.click(await screen.findByRole("button", { name: "Reject" }));
    expect(screen.queryByRole("heading", { name: "Repeated searches" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Restore 1 rejected" }));
    expect(screen.getByRole("heading", { name: "Repeated searches" })).toBeInTheDocument();
    expect(asked.map((c) => c.cmd)).toEqual(["diagnose"]);
  });

  it("compares a candidate run against this one as the baseline and says what can be claimed", async () => {
    const user = userEvent.setup();
    const asked: { cmd: string }[] = [];
    const invoke = bridge(asked);
    render(<DiagnosticsView run="one" invoke={invoke} runs={[run("one"), run("two")]} recorded={invoke} show={() => {}} />);
    await user.selectOptions(await screen.findByLabelText("Candidate run"), "two");
    await user.click(screen.getByRole("button", { name: "Compare with this run" }));
    expect(await screen.findByText(comparison.claim)).toBeInTheDocument();
    expect(asked[1]).toEqual({ cmd: "compare", a: "one", b: "two" });
  });

  it("says why a candidate cannot be compared with a run that is not recorded", async () => {
    const invoke = bridge([]);
    render(<DiagnosticsView run="fixture" invoke={invoke} runs={[run("two")]} recorded={invoke} show={() => {}} />);
    expect(await screen.findByText(/not one of the recorded runs/)).toBeInTheDocument();
  });
});
