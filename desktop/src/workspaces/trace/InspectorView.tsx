import { useEffect, useState } from "react";
import type { EdgeDto } from "../../../../crates/aibus-bridge/bindings/EdgeDto";
import type { GraphNodeDto } from "../../../../crates/aibus-bridge/bindings/GraphNodeDto";
import type { ToolCallDto } from "../../../../crates/aibus-bridge/bindings/ToolCallDto";
import { loadAgentTools, loadEdge } from "../../../../crates/aibus-bridge/ts/bridge";
import { duration } from "../../data/format";
import { statusOf } from "../run/graph/model";
import { useTrace } from "./context";
import { Metrics, Transcript } from "./Telemetry";

/** The edge into a node with the event ids behind it, or why there is none to show. */
function EdgeDetails({ node }: { node: GraphNodeDto }) {
  const { run, invoke, graph } = useTrace();
  const [found, setFound] = useState<{ for: GraphNodeDto; edge: EdgeDto; total: number } | { for: GraphNodeDto; error: string } | null>(null);
  useEffect(() => {
    if (!run || !invoke || node.level === null) return;
    let stop = false;
    loadEdge(invoke, run, node.attempt_id, node.agent_id).then(
      (r) => !stop && setFound({ for: node, ...r }),
      (e) => !stop && setFound({ for: node, error: String(e) }),
    );
    return () => void (stop = true);
  }, [run, invoke, node]);
  if (node.level === null) return <p className="muted">This agent has no delegation edge.</p>;
  const now = found && found.for.agent_id === node.agent_id && found.for.attempt_id === node.attempt_id ? found : null;
  return (
    <section aria-label="Delegation edge">
      <h3>Delegation edge</h3>
      {node.parent === null && <p>{graph?.parent_unavailable}</p>}
      <dl>
        <dt>from</dt><dd>{node.parent ?? "unavailable"}</dd>
        <dt>to</dt><dd>{node.agent_id}</dd>
        <dt>evidence level</dt><dd>{node.level}{node.cross_checked ? ", cross-checked by more than one channel" : ""}</dd>
        <dt>via tool use</dt><dd>{node.via_tool_use_id ?? "unavailable"}</dd>
        <dt>attempt</dt><dd>{node.attempt_id}</dd>
      </dl>
      <h3>Supporting events</h3>
      {now && "error" in now && <p>Evidence unavailable: {now.error}</p>}
      {now && "edge" in now && now.total === 0 && <p>Evidence unavailable.</p>}
      {now && "edge" in now && now.total > 0 && (
        <ul aria-label="Supporting event ids">
          {now.edge.sources.map((s) => (
            <li key={s.event_id}>
              <code>{s.event_id}</code> {s.visibility}/{s.origin}
            </li>
          ))}
          {now.total > now.edge.sources.length && <li>and {now.total - now.edge.sources.length} more</li>}
        </ul>
      )}
    </section>
  );
}

/** One page of the agent's tool calls at a time. */
function Tools({ node }: { node: GraphNodeDto }) {
  const { run, invoke } = useTrace();
  const [offset, setOffset] = useState(0);
  const [page, setPage] = useState<{ tools: ToolCallDto[]; total: number }>({ tools: [], total: 0 });
  useEffect(() => {
    if (!run || !invoke || node.tools === 0) return;
    let stop = false;
    loadAgentTools(invoke, run, node.attempt_id, node.agent_id, offset).then(
      (r) => !stop && setPage(r),
      () => !stop && setPage({ tools: [], total: 0 }),
    );
    return () => void (stop = true);
  }, [run, invoke, node, offset]);
  if (node.tools === 0) return <p className="muted">No tool calls recorded.</p>;
  return (
    <section aria-label="Tool calls">
      <h3>Tool calls ({node.tools})</h3>
      <ul>
        {page.tools.map((t) => (
          <li key={t.tool_use_id}>
            {t.name ?? "tool"}: {t.outcome} <code>{t.tool_use_id}</code>
          </li>
        ))}
      </ul>
      {page.total > page.tools.length && (
        <p>
          <button type="button" className="chip" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - 200))}>Earlier</button>{" "}
          <button type="button" className="chip" disabled={offset + page.tools.length >= page.total} onClick={() => setOffset(offset + 200)}>Later</button>
        </p>
      )}
    </section>
  );
}

export function InspectorView() {
  const { graph, selection } = useTrace();
  const node = selection ? graph?.nodes.get(selection.key) : undefined;
  return (
    <div className="panel" data-testid="inspector">
      {selection?.event && <Transcript key={selection.event} eventId={selection.event} />}
      {!node && !selection?.event && <><h3>Details</h3><p className="muted">Pick an agent, an edge label or a timeline row.</p></>}
      {node && selection?.kind === "agent" && (
        <>
          <h3>Agent {node.role ?? ""}</h3>
          <dl>
            <dt>id</dt><dd>{node.agent_id}</dd>
            <dt>provider</dt><dd>{node.provider ?? "unknown"}</dd>
            <dt>status</dt><dd>{statusOf(node)}</dd>
            <dt>duration</dt><dd>{duration(node.started_at, node.ended_at)}</dd>
            <dt>failed tool calls</dt><dd>{node.tools_failed}</dd>
            <dt>attempt</dt><dd>{node.attempt_id}</dd>
            <dt>workflow run</dt><dd>{graph?.workflow_run_id ?? "unknown"}</dd>
            <dt>delegated by tool use</dt><dd>{node.via_tool_use_id ?? (node.level === null ? "none" : "unavailable")}</dd>
          </dl>
          <Metrics title="Agent metrics" attempt={node.attempt_id} agent={node.agent_id} />
          <EdgeDetails node={node} />
          <Tools key={selection.key} node={node} />
        </>
      )}
      {node && selection?.kind === "edge" && <EdgeDetails node={node} />}
      <h3>Run</h3>
      {graph && (
        <dl>
          <dt>agents</dt><dd>{graph.agents}</dd>
          <dt>tools</dt><dd>{graph.tools}</dd>
          <dt>events</dt><dd>{graph.events}</dd>
          <dt>reported gaps</dt><dd>{graph.gaps}</dd>
          <dt>attempt</dt><dd>{graph.attempts[0]?.status ?? "no end recorded"}</dd>
        </dl>
      )}
      {graph?.attempts.map((a) => <Metrics key={a.attempt_id} title="Attempt metrics" attempt={a.attempt_id} agent={null} />)}
    </div>
  );
}
