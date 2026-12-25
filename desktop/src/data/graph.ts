// The graph as the webview holds it: deltas applied by (attempt, driver). A node that did not change
// keeps its object, so React redraws only what moved.
import type { GraphDelta } from "../../../crates/busfactory-bridge/bindings/GraphDelta";
import type { GraphNodeDto } from "../../../crates/busfactory-bridge/bindings/GraphNodeDto";

export const keyOf = (attempt: string, driver: string) => `${attempt}/${driver}`;

export interface Graph extends Omit<GraphDelta, "nodes" | "after" | "more"> {
  /** Keyed by `keyOf`, in the order drivers first appeared. */
  nodes: ReadonlyMap<string, GraphNodeDto>;
}

const same = (a: GraphDelta["attempts"], b: GraphDelta["attempts"]) =>
  a.length === b.length && a.every((x, i) => x.status === b[i].status && x.attempt_id === b[i].attempt_id);

/** Returns `held` itself when the delta changes nothing, so a quiet run renders nothing. */
export function applyDelta(held: Graph | null, delta: GraphDelta): Graph {
  const { nodes: changed, after: _after, more: _more, ...head } = delta;
  if (
    held &&
    changed.length === 0 &&
    held.events === head.events &&
    held.next === head.next &&
    same(held.attempts, head.attempts)
  )
    return held;
  let nodes = held?.nodes ?? new Map<string, GraphNodeDto>();
  if (changed.length) {
    const copy = new Map(nodes);
    for (const n of changed) copy.set(keyOf(n.attempt_id, n.driver_id), n);
    nodes = copy;
  }
  return { ...head, nodes };
}
