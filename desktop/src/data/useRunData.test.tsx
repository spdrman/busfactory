// @vitest-environment jsdom
// #310: following a run by cursor, and starting over when the trace under it is replaced.
import { renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { Invoke } from "../../../crates/busfactory-bridge/ts/bridge";
import { agent } from "../workspaces/run/testNodes";
import { useRunData } from "./useRunData";

const ok = (reply: unknown) => JSON.stringify({ status: "ok", reply });
const delta = (after: string | null, next: string, nodes: unknown[]) => ({
  kind: "graph",
  delta: { schema_version: 1, run: "r", after, next, more: false, workflow_run_id: "wf", events: 1, agents: 1, tools: 0, gaps: 0, attempts: [{ attempt_id: "att", status: null, requires_reconciliation: false }], nodes, levels: "", parent_unavailable: "" },
});

describe("useRunData", () => {
  it("asks only for what is after its cursor, and reloads when the cursor is unknown", async () => {
    const asked: (string | null)[] = [];
    let replaced = false;
    const invoke: Invoke = async (json) => {
      const { command } = JSON.parse(json);
      if (command.cmd === "events") return ok({ kind: "events", batch: { schema_version: 1, run: "r", after: command.after, events: [], next: command.after, more: false } });
      asked.push(command.after);
      if (command.after === "e1" && !replaced) {
        replaced = true;
        return JSON.stringify({ status: "error", error: { code: "cursor_unknown", message: "reload" } });
      }
      return ok(delta(command.after, replaced ? "e2" : "e1", command.after === null ? [agent(replaced ? "new" : "old", null)] : []));
    };
    const { result, unmount } = renderHook(() => useRunData(invoke, "r"));
    await waitFor(() => expect([...(result.current.graph?.nodes.keys() ?? [])]).toEqual(["att/new"]));
    await waitFor(() => expect(asked.slice(0, 4)).toEqual([null, "e1", null, "e2"]));
    expect(result.current.error).toBeNull();
    unmount();
  });
});
