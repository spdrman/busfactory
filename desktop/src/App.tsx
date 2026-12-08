import { useEffect, useState } from "react";
import { useRunData } from "./data/useRunData";
import type { Workspace } from "./shell/registry";
import { Shell } from "./shell/Shell";
import { ProvidersWorkspace } from "./workspaces/providers";
import { ProvenanceBanner, RunWorkspace, useRunSource } from "./workspaces/run";
import { TraceContext, TraceWorkspace, type Selection } from "./workspaces/trace";
import { WorkflowWorkspace } from "./workspaces/workflow";

// The data hooks live here, above the shell, so they survive any workspace switch.
export function App() {
  const from = useRunSource();
  const { graph, events, error } = useRunData(from.invoke, from.run);
  const [selection, select] = useState<Selection | null>(null);
  useEffect(() => select(null), [from.run]);
  const problem = error ?? from.error;
  const workspaces: Workspace[] = [
    { id: "workflow", label: "Workflow", render: () => <WorkflowWorkspace /> },
    { id: "run", label: "Run", render: () => <RunWorkspace error={problem} /> },
    { id: "trace", label: "Trace", render: () => <TraceWorkspace /> },
    { id: "providers", label: "Providers", render: () => <ProvidersWorkspace /> },
  ];
  return (
    <TraceContext.Provider value={{ run: from.run, invoke: from.invoke, graph, events, selection, select }}>
      <Shell
        workspaces={workspaces}
        header={<ProvenanceBanner from={from} />}
        commands={[
          { id: "replay-fixture", label: "Replay the fixture", run: () => void from.replayFixture() },
          ...from.runs.map((r) => ({ id: `run:${r.id}`, label: `Open recorded run ${r.id} (${r.state})`, run: () => from.open(r.id) })),
        ]}
      />
    </TraceContext.Provider>
  );
}
