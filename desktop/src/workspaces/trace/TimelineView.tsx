import { useEffect, useRef } from "react";
import { keyOf } from "../../data/graph";
import { useTrace } from "./context";

// The newest events only. The virtualised timeline over the whole run is #311.
export function TimelineView() {
  const { events, selection, select } = useTrace();
  const end = useRef<HTMLTableRowElement>(null);
  const last = events[events.length - 1]?.event_id;
  useEffect(() => end.current?.scrollIntoView?.({ block: "nearest" }), [last]);
  if (!events.length) return <div className="panel muted">Waiting for events...</div>;
  return (
    <div className="panel">
      <table aria-label="Timeline of normalised events">
        <thead>
          <tr><th>#</th><th>Kind</th><th>Agent</th><th>Evidence</th><th>Origin</th></tr>
        </thead>
        <tbody>
          {events.map((r) => {
            const key = r.agent_id === null ? null : keyOf(r.attempt_id, r.agent_id);
            const pick = () => select(key === null ? null : { kind: "agent", key });
            return (
              <tr key={r.event_id} data-selected={key !== null && selection?.key === key} tabIndex={0} aria-label={`Event ${r.position}, ${r.kind}`} onClick={pick} onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); pick(); } }}>
                <td>{r.position}</td>
                <td>{r.kind}{r.corroborates ? " (corroborates)" : ""}</td>
                <td>{r.agent_id?.slice(0, 12) ?? ""}</td>
                <td>{r.visibility}</td>
                <td>{r.origin}</td>
              </tr>
            );
          })}
          <tr ref={end} />
        </tbody>
      </table>
    </div>
  );
}
