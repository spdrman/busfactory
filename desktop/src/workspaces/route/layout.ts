// Where a node goes when nobody has put it anywhere: a top to bottom DAG layout. A position set by
// hand (kept in the file's [ui] table) always wins.
import dagre from "@dagrejs/dagre";
import type { Draft } from "../../../../crates/busfactory-bridge/bindings/Draft";
import { chain, keys } from "./designer";

export const STOP_W = 240;
export const STOP_H = 96;

export function layout(draft: Draft): { x: number; y: number }[] {
  const graph = new dagre.graphlib.Graph();
  graph.setGraph({ rankdir: "TB", nodesep: 40, ranksep: 64 });
  graph.setDefaultEdgeLabel(() => ({}));
  const k = keys(draft.stops);
  k.forEach((key) => graph.setNode(key, { width: STOP_W, height: STOP_H }));
  const forward = draft.connections.length ? draft.connections.filter((r) => r.max_iterations === null).map((r) => [r.from, r.to]) : chain(draft);
  const delegations = draft.stops.flatMap((s, i) => (s.parent ? [[s.parent, k[i]]] : []));
  for (const [from, to] of [...forward, ...delegations]) {
    if (graph.hasNode(from) && graph.hasNode(to)) graph.setEdge(from, to);
  }
  dagre.layout(graph);
  return draft.stops.map((s, i) => {
    if (s.position) return s.position;
    const at = graph.node(k[i]);
    return { x: Math.round(at.x - STOP_W / 2), y: Math.round(at.y - STOP_H / 2) };
  });
}
