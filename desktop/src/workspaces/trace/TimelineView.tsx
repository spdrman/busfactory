import { memo, useEffect, useRef } from "react";
import type { EventDto } from "../../../../crates/aibus-bridge/bindings/EventDto";
import { keyOf } from "../../data/graph";
import { useTrace, type Selection } from "./context";

// A row is drawn again only when its selection changes, so an append costs one new row.
const Row = memo(function Row({ r, selected, select }: { r: EventDto; selected: boolean; select: (s: Selection | null) => void }) {
  const pick = () => select(r.agent_id === null ? null : { kind: "agent", key: keyOf(r.attempt_id, r.agent_id) });
  return (
    <tr data-selected={selected} tabIndex={0} aria-label={`Event ${r.position}, ${r.kind}`} onClick={pick} onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); pick(); } }}>
      <td>{r.position}</td>
      <td>{r.kind}{r.corroborates ? " (corroborates)" : ""}</td>
      <td>{r.agent_id?.slice(0, 12) ?? ""}</td>
      <td>{r.visibility}</td>
      <td>{r.origin}</td>
    </tr>
  );
});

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
          {events.map((r) => (
            <Row key={r.event_id} r={r} select={select} selected={r.agent_id !== null && selection?.key === keyOf(r.attempt_id, r.agent_id)} />
          ))}
          <tr ref={end} />
        </tbody>
      </table>
    </div>
  );
}
