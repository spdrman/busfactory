import { createContext, useContext } from "react";
import type { Invoke } from "../../../../crates/busfactory-bridge/ts/bridge";
import type { Graph } from "../../data/graph";
import type { ArtifactAction } from "../../data/ipc";

/** A node of the graph, or the delegation edge into it. `key` is `keyOf(attempt, driver)`, or empty
    for an event no driver owns. `event` is set when one event was picked in the timeline. */
export interface Selection {
  kind: "driver" | "edge";
  key: string;
  event?: string;
}

// What every trace view reads: the followed run and the shared selection, so clicking in one view
// highlights the same thing in the others.
export interface TraceState {
  run: string | null;
  invoke: Invoke | null;
  graph: Graph | null;
  selection: Selection | null;
  select: (s: Selection | null) => void;
  /** Asks the host to show or open the artifact an event names. The host finds and checks the file. */
  artifact?: (eventId: string, action: ArtifactAction) => Promise<void>;
}

export const TraceContext = createContext<TraceState>({ run: null, invoke: null, graph: null, selection: null, select: () => {} });
export const useTrace = () => useContext(TraceContext);
