import { Controls, ReactFlow, ReactFlowProvider, useReactFlow } from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Visibility } from "../../../../../crates/aibus-bridge/bindings/Visibility";
import { useTrace } from "../../trace/context";
import { layout, NODE_H, NODE_W } from "./layout";
import { FULL_VIEW, visibleGraph, type StatusFilter, type View } from "./model";
import { AgentNode, DelegationEdge, type AgentFlowNode, type DelegationFlowEdge } from "./parts";

const nodeTypes = { agent: AgentNode };
const edgeTypes = { delegation: DelegationEdge };
const LEVELS: (Visibility | "all")[] = ["all", "observed", "correlated", "inferred", "unavailable"];

function Canvas() {
  const { graph, selection, select } = useTrace();
  const [view, setView] = useState<View>(FULL_VIEW);
  const flow = useReactFlow();
  const visible = useMemo(() => visibleGraph(graph?.nodes ?? new Map(), view), [graph?.nodes, view]);
  const positions = useMemo(() => layout(visible.shown), [visible]);

  const toggle = useCallback(
    (key: string) =>
      setView((v) => {
        const collapsed = new Set(v.collapsed);
        if (!collapsed.delete(key)) collapsed.add(key);
        return { ...v, collapsed };
      }),
    [],
  );

  // An agent that did not change keeps its node object, so only what moved is drawn again.
  const cache = useRef(new Map<string, { stamp: unknown[]; node: AgentFlowNode }>());
  const nodes = useMemo(() => {
    const next = new Map<string, { stamp: unknown[]; node: AgentFlowNode }>();
    for (const s of visible.shown) {
      const at = positions.get(s.key)!;
      const selected = selection?.key === s.key && selection.kind === "agent";
      const stamp = [s.node, at.x, at.y, s.children, s.collapsed, s.match, selected];
      const had = cache.current.get(s.key);
      next.set(
        s.key,
        had && had.stamp.every((v, i) => v === stamp[i])
          ? had
          : {
              stamp,
              node: {
                id: s.key,
                type: "agent",
                position: at,
                width: NODE_W,
                height: NODE_H,
                // React Flow turns pointer events off on a node it can neither drag nor select;
                // the node's own buttons need them.
                style: { pointerEvents: "all" },
                data: {
                  node: s.node,
                  children: s.children,
                  collapsed: s.collapsed,
                  match: s.match,
                  selected,
                  onSelect: () => select({ kind: "agent", key: s.key }),
                  onToggle: () => toggle(s.key),
                  onEdge: () => select({ kind: "edge", key: s.key }),
                },
              },
            },
      );
    }
    cache.current = next;
    return [...next.values()].map((v) => v.node);
  }, [visible, positions, selection, select, toggle]);

  const edges = useMemo(
    () =>
      visible.shown
        .filter((s) => s.parent !== null && s.node.level !== null)
        .map(
          (s): DelegationFlowEdge => ({
            id: `e:${s.key}`,
            type: "delegation",
            source: s.parent!,
            target: s.key,
            data: {
              level: s.node.level!,
              crossChecked: s.node.cross_checked,
              selected: selection?.key === s.key && selection.kind === "edge",
              onSelect: () => select({ kind: "edge", key: s.key }),
            },
          }),
        ),
    [visible, selection, select],
  );

  // Every workspace stays mounted. A canvas nobody can see is not redrawn as events arrive.
  const canvas = useRef<HTMLDivElement>(null);
  const [onScreen, setOnScreen] = useState(typeof IntersectionObserver === "undefined");
  useEffect(() => {
    if (typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver((entries) => setOnScreen(entries[entries.length - 1].isIntersecting));
    observer.observe(canvas.current!);
    return () => observer.disconnect();
  }, []);
  const drawn = useRef<{ nodes: AgentFlowNode[]; edges: DelegationFlowEdge[] }>({ nodes: [], edges: [] });
  if (onScreen) drawn.current = { nodes, edges };

  // Fit when the view changes or the first nodes arrive, never on a live append: the person
  // reading the graph keeps their place while events stream in.
  const any = drawn.current.nodes.length > 0;
  useEffect(() => {
    if (!any) return;
    const frame = requestAnimationFrame(() => void flow.fitView({ padding: 0.1, maxZoom: 1 }));
    return () => cancelAnimationFrame(frame);
  }, [any, view, graph?.run, flow]);

  const focusable = selection?.key ?? null;
  return (
    <div className="graph">
      <div className="graph__bar" role="toolbar" aria-label="Graph view">
        <input type="search" aria-label="Search agents" placeholder="Search id, role, status" value={view.search} onChange={(e) => setView({ ...view, search: e.target.value })} />
        <label>
          Evidence{" "}
          <select value={view.level} onChange={(e) => setView({ ...view, level: e.target.value as View["level"] })}>
            {LEVELS.map((l) => (
              <option key={l} value={l}>{l}</option>
            ))}
          </select>
        </label>
        <label>
          Status{" "}
          <select value={view.status} onChange={(e) => setView({ ...view, status: e.target.value as StatusFilter })}>
            <option value="all">all</option>
            <option value="running">running</option>
            <option value="failed">failed</option>
          </select>
        </label>
        {view.focus === null ? (
          <button type="button" className="chip" disabled={focusable === null} onClick={() => setView({ ...view, focus: focusable })}>
            Focus subtree
          </button>
        ) : (
          <button type="button" className="chip" onClick={() => setView({ ...view, focus: null })}>
            Show whole run
          </button>
        )}
        <span role="status" className="muted">
          {graph ? `${visible.shown.length} of ${graph.agents} agents shown` : "Waiting for events..."}
          {visible.hidden > 0 ? `, ${visible.hidden} not shown: search, focus or expand to reach them` : ""}
        </span>
      </div>
      {graph && <p className="graph__legend muted">{graph.levels}</p>}
      <div className="graph__canvas" aria-label="Agent graph: who delegated to whom" role="group" ref={canvas}>
        <ReactFlow
          nodes={drawn.current.nodes}
          edges={drawn.current.edges}
          nodeTypes={nodeTypes}
          edgeTypes={edgeTypes}
          nodesDraggable={false}
          nodesConnectable={false}
          nodesFocusable={false}
          edgesFocusable={false}
          elementsSelectable={false}
          deleteKeyCode={null}
          minZoom={0.05}
        >
          <Controls showInteractive={false} />
        </ReactFlow>
      </div>
    </div>
  );
}

export function GraphView() {
  return (
    <ReactFlowProvider>
      <Canvas />
    </ReactFlowProvider>
  );
}
