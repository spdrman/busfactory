import { useEffect, useState } from "react";
import { bridgeFor, inTauri, openArtifact } from "./data/ipc";
import { useRunData } from "./data/useRunData";
import type { Workspace } from "./shell/registry";
import { Shell } from "./shell/Shell";
import { ProvidersWorkspace } from "./workspaces/providers";
import { ReplayWorkspace } from "./workspaces/replay";
import { ProvenanceBanner, RunWorkspace, useRunSource } from "./workspaces/run";
import { TraceContext, TraceWorkspace, type Selection } from "./workspaces/trace";
import { WorkflowWorkspace } from "./workspaces/workflow";

// Comparing reads recorded runs, whatever the followed source is.
const recorded = inTauri() ? bridgeFor("runs") : null;

// The data hooks live here, above the shell, so they survive any workspace switch.
export function App() {
  const from = useRunSource();
  const { graph, error } = useRunData(from.invoke, from.run);
  const [selection, select] = useState<Selection | null>(null);
  useEffect(() => select(null), [from.run]);
  const problem = error ?? from.error;
  const workspaces: Workspace[] = [
    { id: "workflow", label: "Workflow", render: () => <WorkflowWorkspace /> },
    { id: "run", label: "Run", render: () => <RunWorkspace error={problem} /> },
    { id: "trace", label: "Trace", render: () => <TraceWorkspace /> },
    { id: "providers", label: "Providers", render: () => <ProvidersWorkspace /> },
    { id: "replay", label: "Replay & Compare", render: () => <ReplayWorkspace runs={from.runs} recorded={recorded} /> },
  ];
  const { source, run } = from;
  const artifact = source && run ? (eventId: string, action: "reveal" | "open") => openArtifact(source, run, eventId, action) : undefined;
  return (
    <TraceContext.Provider value={{ run, invoke: from.invoke, graph, selection, select, artifact }}>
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
