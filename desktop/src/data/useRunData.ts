// Follows one run: graph deltas and event batches by cursor, never a whole projection.
import { useEffect, useState } from "react";
import type { EventDto } from "../../../crates/aibus-bridge/bindings/EventDto";
import { BridgeFailure, loadGraph, Subscriber, type Invoke } from "../../../crates/aibus-bridge/ts/bridge";
import { applyDelta, type Graph } from "./graph";

/** The newest events kept for the timeline. */
export const TAIL = 500;
/** Wait between looks at a run that is still going, and at one that has ended and gone quiet. */
const OPEN_MS = 50;
const ENDED_MS = 1000;
/** How long an ended run has to bring nothing new before it is looked at less often. */
const QUIET_MS = 2000;

export interface RunData {
  graph: Graph | null;
  events: EventDto[];
  error: string | null;
}

const NOTHING: RunData = { graph: null, events: [], error: null };

export function useRunData(invoke: Invoke | null, run: string | null): RunData {
  const [state, setState] = useState<{ run: string | null; data: RunData }>({ run: null, data: NOTHING });
  useEffect(() => {
    if (!invoke || !run) return;
    let stop = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let graph: Graph | null = null;
    let events: EventDto[] = [];
    let sub = new Subscriber(run);
    let changedAt = Date.now();
    // Set while an error is on screen, so the first answer after it takes it down.
    let failed = false;
    const publish = (error: string | null = null) => {
      failed = error !== null;
      setState({ run, data: { graph, events, error } });
    };
    const tick = async () => {
      let wait = ENDED_MS;
      try {
        const delta = await loadGraph(invoke, run, graph?.next ?? null);
        if (stop) return;
        const next = applyDelta(graph, delta);
        let changed = next !== graph;
        graph = next;
        if (changed) publish();
        const batch = await sub.fetch(invoke, 500);
        if (stop) return;
        if (sub.apply(batch) && batch.events.length) {
          const first = events.length === 0;
          events = events.concat(batch.events).slice(-TAIL);
          // While catching up on a long run, show the first screen and then the tail: redrawing
          // the table for every batch in between would keep the window from answering.
          if (first || !batch.more) publish();
          changed = true;
        }
        if (failed) publish();
        const open = graph.attempts.length === 0 || graph.attempts.some((a) => a.status === null);
        if (changed) changedAt = Date.now();
        wait = delta.more || batch.more ? 0 : open || Date.now() - changedAt < QUIET_MS ? OPEN_MS : ENDED_MS;
      } catch (e) {
        if (stop) return;
        if (e instanceof BridgeFailure && e.error.code === "cursor_unknown") {
          // The trace was replaced: start over.
          graph = null;
          events = [];
          sub = new Subscriber(run);
          wait = 0;
        } else publish(String(e instanceof Error ? e.message : e));
      }
      timer = setTimeout(() => void tick(), wait);
    };
    setState({ run, data: NOTHING });
    void tick();
    return () => {
      stop = true;
      clearTimeout(timer);
    };
  }, [invoke, run]);
  // Never the previous run's data under the new run's name.
  return state.run === run ? state.data : NOTHING;
}
