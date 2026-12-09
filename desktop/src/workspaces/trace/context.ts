import { createContext, useContext } from "react";
import type { EventDto } from "../../../../crates/aibus-bridge/bindings/EventDto";
import type { Invoke } from "../../../../crates/aibus-bridge/ts/bridge";
import type { Graph } from "../../data/graph";

/** A node of the graph, or the delegation edge into it. `key` is `keyOf(attempt, agent)`. */
export interface Selection {
  kind: "agent" | "edge";
  key: string;
}

// What every trace view reads: the followed run and the shared selection, so clicking in one view
// highlights the same thing in the others.
export interface TraceState {
  run: string | null;
  invoke: Invoke | null;
  graph: Graph | null;
  events: EventDto[];
  selection: Selection | null;
  select: (s: Selection | null) => void;
}

export const TraceContext = createContext<TraceState>({ run: null, invoke: null, graph: null, events: [], selection: null, select: () => {} });
export const useTrace = () => useContext(TraceContext);
