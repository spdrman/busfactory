import { useEffect, useState } from "react";
import { openArtifact } from "./data/ipc";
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
  const { graph, error } = useRunData(from.invoke, from.run);
  const [selection, select] = useState<Selection | null>(null);
  useEffect(() => select(null), [from.run]);
  const problem = error ?? from.error;
  const workspaces: Workspace[] = [
    { id: "workflow", label: "Workflow", render: () => <WorkflowWorkspace /> },
    { id: "run", label: "Run", render: () => <RunWorkspace error={problem} /> },
    { id: "trace", label: "Trace", render: () => <TraceWorkspace /> },
    { id: "providers", label: "Providers", render: () => <ProvidersWorkspace /> },
  ];
  const { source, run } = from;
  const artifact = source && run ? (eventId: string, action: "reveal" | "open") => openArtifact(source, run, eventId, action) : undefined;
  return (
    <TraceContext.Provider value={{ run, invoke: from.invoke, graph, selection, select, artifact }}>
      <Shell workspaces={workspaces} header={<ProvenanceBanner from={from} />} />
    </TraceContext.Provider>
  );
}
