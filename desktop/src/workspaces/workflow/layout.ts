// Where a node goes when nobody has put it anywhere: a top to bottom DAG layout. A position set by
// hand (kept in the file's [ui] table) always wins.
import dagre from "@dagrejs/dagre";
import type { Draft } from "../../../../crates/busfactory-bridge/bindings/Draft";
import { chain, keys } from "./designer";

export const STEP_W = 240;
export const STEP_H = 96;

export function layout(draft: Draft): { x: number; y: number }[] {
  const graph = new dagre.graphlib.Graph();
  graph.setGraph({ rankdir: "TB", nodesep: 40, ranksep: 64 });
  graph.setDefaultEdgeLabel(() => ({}));
  const k = keys(draft.steps);
  k.forEach((key) => graph.setNode(key, { width: STEP_W, height: STEP_H }));
  const forward = draft.routes.length ? draft.routes.filter((r) => r.max_iterations === null).map((r) => [r.from, r.to]) : chain(draft);
  const delegations = draft.steps.flatMap((s, i) => (s.parent ? [[s.parent, k[i]]] : []));
  for (const [from, to] of [...forward, ...delegations]) {
    if (graph.hasNode(from) && graph.hasNode(to)) graph.setEdge(from, to);
  }
  dagre.layout(graph);
  return draft.steps.map((s, i) => {
    if (s.position) return s.position;
    const at = graph.node(k[i]);
    return { x: Math.round(at.x - STEP_W / 2), y: Math.round(at.y - STEP_H / 2) };
  });
}
