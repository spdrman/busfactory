// The planned graph: what the file asks for, not what happened. Recorded runs are the Run
// workspace's. Plan-only stops say so on the node.
import { Background, Controls, Handle, MarkerType, Position, ReactFlow, useNodesState, type Edge, type Node, type NodeProps } from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { memo, useEffect, useMemo } from "react";
import type { CheckDto } from "../../../../crates/busfactory-bridge/bindings/CheckDto";
import type { Draft } from "../../../../crates/busfactory-bridge/bindings/Draft";
import type { DraftStop } from "../../../../crates/busfactory-bridge/bindings/DraftStop";
import { chain, connect, keys, setStop } from "./designer";
import { layout, STOP_H, STOP_W } from "./layout";

type StopData = { stop: DraftStop; name: string; selected: boolean; planOnly: string[]; approvals: string[]; errors: number; onSelect: () => void };
type StopNode = Node<StopData, "stop">;

const PlanNode = memo(function PlanNode({ data }: NodeProps<StopNode>) {
  const { stop, name, selected, planOnly, approvals, errors } = data;
  return (
    <div className="plan-node" data-selected={selected} data-plan-only={planOnly.length > 0} data-error={errors > 0}>
      <Handle type="target" position={Position.Top} />
      <button type="button" className="plan-node__main nopan" aria-pressed={selected} onClick={data.onSelect} aria-label={`Planned stop ${name}`}>
        <strong>{name}</strong>
        <span className="sub">
          {stop.driver} · {stop.model ?? "driver's model"}
        </span>
        <span className="sub">
          {stop.runtime}
          {stop.gate ? " · gate" : ""}
          {approvals.length ? " · needs approval" : ""}
        </span>
        <span className="sub">
          {errors ? `${errors} problem${errors > 1 ? "s" : ""}` : planOnly.length ? "plan only: does not run yet" : "planned"}
        </span>
      </button>
      <Handle type="source" position={Position.Bottom} />
    </div>
  );
});

const nodeTypes = { stop: PlanNode };

export function PlanGraph({ draft, check, selected, onSelect, onChange }: { draft: Draft; check: CheckDto | null; selected: number; onSelect: (i: number) => void; onChange: (next: Draft) => void }) {
  const names = useMemo(() => keys(draft.stops), [draft.stops]);
  const placed = useMemo(() => layout(draft), [draft]);
  const [nodes, setNodes, onNodesChange] = useNodesState<StopNode>([]);

  useEffect(() => {
    setNodes(
      draft.stops.map((stop, i) => {
        const planned = check?.stops.find((s) => s.key === names[i]);
        return {
          id: names[i],
          type: "stop",
          position: placed[i],
          width: STOP_W,
          height: STOP_H,
          data: {
            stop,
            name: names[i],
            selected: i === selected,
            planOnly: planned?.plan_only ?? [],
            approvals: planned?.approvals ?? [],
            errors: check?.errors.filter((e) => e.stop === i + 1).length ?? 0,
            onSelect: () => onSelect(i),
          },
        };
      }),
    );
  }, [draft, check, selected, names, placed, onSelect, setNodes]);

  const edges = useMemo(() => {
    const edge = (id: string, source: string, target: string, kind: string, label: string): Edge => ({
      id,
      source,
      target,
      label,
      className: `plan-edge plan-edge--${kind}`,
      markerEnd: { type: MarkerType.ArrowClosed },
    });
    const flow = draft.connections.length
      ? draft.connections.map((r, i) => edge(`r${i}`, r.from, r.to, r.max_iterations === null ? "connection" : "loop", r.max_iterations === null ? r.when || "completed" : `loop, at most ${r.max_iterations}`))
      : chain(draft).map(([a, b]) => edge(`c:${b}`, a, b, "chain", "next"));
    const delegations = draft.stops.flatMap((s, i) => (s.parent ? [edge(`d${i}`, s.parent, names[i], "delegation", "launches")] : []));
    return [...flow, ...delegations];
  }, [draft, names]);

  return (
    <div className="graph__canvas" role="group" aria-label="Planned route graph">
      <ReactFlow
        nodes={nodes}
        edges={edges}
        nodeTypes={nodeTypes}
        onNodesChange={onNodesChange}
        onConnect={(c) => onChange(connect(draft, c.source, c.target))}
        onNodeDragStop={(_, node) => {
          const i = names.indexOf(node.id);
          if (i >= 0) onChange(setStop(draft, i, { position: { x: Math.round(node.position.x), y: Math.round(node.position.y) } }));
        }}
        deleteKeyCode={null}
        fitView
        fitViewOptions={{ maxZoom: 1 }}
        minZoom={0.1}
      >
        <Background />
        <Controls showInteractive={false} />
      </ReactFlow>
    </div>
  );
}
