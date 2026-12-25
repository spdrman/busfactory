// The node and the edge of the run graph. Both say in words what their lines and borders say, and
// every control is a button, so the keyboard reaches all of it.
import { BaseEdge, EdgeLabelRenderer, getSmoothStepPath, Handle, Position, type Edge, type EdgeProps, type Node, type NodeProps } from "@xyflow/react";
import { memo } from "react";
import type { GraphNodeDto } from "../../../../../crates/busfactory-bridge/bindings/GraphNodeDto";
import type { Visibility } from "../../../../../crates/busfactory-bridge/bindings/Visibility";
import { duration } from "../../../data/format";
import { statusOf } from "./model";

export type DriverData = {
  node: GraphNodeDto;
  children: number;
  collapsed: boolean;
  match: boolean;
  selected: boolean;
  onSelect: () => void;
  onToggle: () => void;
  onEdge: () => void;
};
export type DriverFlowNode = Node<DriverData, "driver">;

export const DriverNode = memo(function DriverNode({ data }: NodeProps<DriverFlowNode>) {
  const { node: n, children, collapsed, match, selected } = data;
  const status = statusOf(n);
  const name = n.role ?? n.driver_id;
  return (
    <div className="driver" data-status={status} data-selected={selected} data-match={match}>
      <Handle type="target" position={Position.Top} isConnectable={false} />
      <button type="button" className="driver__main nodrag nopan" aria-pressed={selected} onClick={data.onSelect} aria-label={`Driver ${name}, ${status}`}>
        <strong>{name}</strong>
        <span className="sub">{n.driver_id.slice(0, 18)}</span>
        <span className="sub">
          {status} · {duration(n.started_at, n.ended_at)} · {n.provider ?? "provider unknown"}
        </span>
        <span className="sub">
          {n.tools} {n.tools === 1 ? "tool" : "tools"}{n.tools_failed ? `, ${n.tools_failed} failed` : ""}
          {n.tools_open ? `, ${n.tools_open} open` : ""}
        </span>
      </button>
      <span className="driver__side">
        {n.level === "unavailable" && (
          <button type="button" className="chip nodrag nopan" data-level="unavailable" onClick={data.onEdge}>
            parent unavailable
          </button>
        )}
        {children > 0 && (
          <button type="button" className="chip nodrag nopan" aria-expanded={!collapsed} onClick={data.onToggle} aria-label={`${collapsed ? "Expand" : "Collapse"} the ${children} children of ${name}`}>
            {collapsed ? `+${children}` : `−${children}`}
          </button>
        )}
      </span>
      <Handle type="source" position={Position.Bottom} isConnectable={false} />
    </div>
  );
});

export type DelegationData = { level: Visibility; crossChecked: boolean; selected: boolean; onSelect: () => void };
export type DelegationFlowEdge = Edge<DelegationData, "delegation">;

export const DelegationEdge = memo(function DelegationEdge({ id, data, target, ...p }: EdgeProps<DelegationFlowEdge>) {
  const [path, , ] = getSmoothStepPath(p);
  const { level, crossChecked, selected, onSelect } = data!;
  return (
    <>
      <BaseEdge id={id} path={path} className={`delegation delegation--${level}${selected ? " delegation--selected" : ""}`} />
      <EdgeLabelRenderer>
        <button
          type="button"
          className="chip edge-label nodrag nopan"
          data-level={level}
          aria-pressed={selected}
          aria-label={`Delegation edge to ${target.slice(target.indexOf("/") + 1)}: ${level}${crossChecked ? ", cross-checked" : ""}`}
          style={{ transform: `translate(-50%, -100%) translate(${p.targetX}px, ${p.targetY - 4}px)` }}
          onClick={onSelect}
        >
          {level}
          {crossChecked ? " ✓" : ""}
        </button>
      </EdgeLabelRenderer>
    </>
  );
});
