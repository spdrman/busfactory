// The planned graph: what the file asks for, not what happened. Recorded runs are the Run
// workspace's. Plan-only steps say so on the node.
import { Background, Controls, Handle, MarkerType, Position, ReactFlow, useNodesState, type Edge, type Node, type NodeProps } from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { memo, useEffect, useMemo } from "react";
import type { CheckDto } from "../../../../crates/busfactory-bridge/bindings/CheckDto";
import type { Draft } from "../../../../crates/busfactory-bridge/bindings/Draft";
import type { DraftStep } from "../../../../crates/busfactory-bridge/bindings/DraftStep";
import { chain, connect, keys, setStep } from "./designer";
import { layout, STEP_H, STEP_W } from "./layout";

type StepData = { step: DraftStep; name: string; selected: boolean; planOnly: string[]; approvals: string[]; errors: number; onSelect: () => void };
type StepNode = Node<StepData, "step">;

const PlanNode = memo(function PlanNode({ data }: NodeProps<StepNode>) {
  const { step, name, selected, planOnly, approvals, errors } = data;
  return (
    <div className="plan-node" data-selected={selected} data-plan-only={planOnly.length > 0} data-error={errors > 0}>
      <Handle type="target" position={Position.Top} />
      <button type="button" className="plan-node__main nopan" aria-pressed={selected} onClick={data.onSelect} aria-label={`Planned step ${name}`}>
        <strong>{name}</strong>
        <span className="sub">
          {step.agent} · {step.model ?? "agent's model"}
        </span>
        <span className="sub">
          {step.runtime}
          {step.gate ? " · gate" : ""}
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

const nodeTypes = { step: PlanNode };

export function PlanGraph({ draft, check, selected, onSelect, onChange }: { draft: Draft; check: CheckDto | null; selected: number; onSelect: (i: number) => void; onChange: (next: Draft) => void }) {
  const names = useMemo(() => keys(draft.steps), [draft.steps]);
  const placed = useMemo(() => layout(draft), [draft]);
  const [nodes, setNodes, onNodesChange] = useNodesState<StepNode>([]);

  useEffect(() => {
    setNodes(
      draft.steps.map((step, i) => {
        const planned = check?.steps.find((s) => s.key === names[i]);
        return {
          id: names[i],
          type: "step",
          position: placed[i],
          width: STEP_W,
          height: STEP_H,
          data: {
            step,
            name: names[i],
            selected: i === selected,
            planOnly: planned?.plan_only ?? [],
            approvals: planned?.approvals ?? [],
            errors: check?.errors.filter((e) => e.step === i + 1).length ?? 0,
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
    const flow = draft.routes.length
      ? draft.routes.map((r, i) => edge(`r${i}`, r.from, r.to, r.max_iterations === null ? "route" : "loop", r.max_iterations === null ? r.when || "completed" : `loop, at most ${r.max_iterations}`))
      : chain(draft).map(([a, b]) => edge(`c:${b}`, a, b, "chain", "next"));
    const delegations = draft.steps.flatMap((s, i) => (s.parent ? [edge(`d${i}`, s.parent, names[i], "delegation", "launches")] : []));
    return [...flow, ...delegations];
  }, [draft, names]);

  return (
    <div className="graph__canvas" role="group" aria-label="Planned workflow graph">
      <ReactFlow
        nodes={nodes}
        edges={edges}
        nodeTypes={nodeTypes}
        onNodesChange={onNodesChange}
        onConnect={(c) => onChange(connect(draft, c.source, c.target))}
        onNodeDragStop={(_, node) => {
          const i = names.indexOf(node.id);
          if (i >= 0) onChange(setStep(draft, i, { position: { x: Math.round(node.position.x), y: Math.round(node.position.y) } }));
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
