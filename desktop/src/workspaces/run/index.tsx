// Run workspace: the live graph of the followed run beside its inspector. The provenance banner is
// not here: the shell keeps it above every workspace.
import { StateNotice } from "../../shell/StateNotice";
import { useTrace } from "../trace/context";
import { InspectorView } from "../trace/InspectorView";
import { GraphView } from "./graph/GraphView";

export { ProvenanceBanner } from "./ProvenanceBanner";
export { useRunSource } from "./useRunSource";

export function RunWorkspace({ error }: { error: string | null }) {
  const { graph } = useTrace();
  if (!graph)
    return (
      <div className="panel">
        {error ? (
          <StateNotice kind="error" title="No run data">{error}</StateNotice>
        ) : (
          <StateNotice kind="empty" title="Waiting for a run">Replay the fixture or pick a recorded run above.</StateNotice>
        )}
      </div>
    );
  return (
    <div className="run">
      {error && <p role="alert" className="run__error">{error}</p>}
      <GraphView />
      <InspectorView />
    </div>
  );
}
