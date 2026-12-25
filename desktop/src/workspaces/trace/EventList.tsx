import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useRef, useState } from "react";
import type { RowDto } from "../../../../crates/busfactory-bridge/bindings/RowDto";
import type { RowFilter } from "../../../../crates/busfactory-bridge/bindings/RowFilter";
import type { Visibility } from "../../../../crates/busfactory-bridge/bindings/Visibility";
import { loadRows } from "../../../../crates/busfactory-bridge/ts/bridge";
import { keyOf } from "../../data/graph";
import { useWindow } from "../../data/useWindow";
import { useTrace } from "./context";

const ROW = 26;
const LEVELS: Visibility[] = ["observed", "correlated", "inferred", "unavailable"];
// The trace's `EventKind` wire names.
const KINDS = [
  "journey_started", "stop_scheduled", "connection_decided", "approval_requested", "approval_resolved", "attempt_started", "attempt_completed",
  "attempt_failed", "driver_started", "driver_stopped", "task_delegated", "message_chunk", "tool_started", "tool_completed", "tool_failed",
  "checkpoint_written", "artifact_created", "usage_reported", "auth_required", "gap_detected", "trace_warning",
];

/** Reveal is one click; opening with the system's app asks first. */
function Artifact({ row }: { row: RowDto }) {
  const { artifact } = useTrace();
  const [asking, setAsking] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  const act = (action: "reveal" | "open") => {
    setAsking(false);
    setFailed(null);
    artifact?.(row.event.event_id, action).catch((e) => setFailed(String(e)));
  };
  return (
    <span className="artifact" onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
      <strong>{row.artifact}</strong>
      {!asking && (
        <>
          <button type="button" className="chip" disabled={!artifact} onClick={() => act("reveal")}>Reveal</button>
          <button type="button" className="chip" disabled={!artifact} onClick={() => setAsking(true)}>Open</button>
        </>
      )}
      {asking && (
        <>
          <span>Open with the system app?</span>
          <button type="button" className="chip" onClick={() => act("open")}>Yes, open</button>
          <button type="button" className="chip" onClick={() => setAsking(false)}>Cancel</button>
        </>
      )}
      {failed && <span role="alert" className="timeline__error" title={failed}>{failed}</span>}
    </span>
  );
}

export function EventList() {
  const { run, invoke, graph, selection, select } = useTrace();
  const [search, setSearch] = useState("");
  const [kind, setKind] = useState("");
  const [level, setLevel] = useState<Visibility | "">("");
  const [failures, setFailures] = useState(false);
  // The driver the list is narrowed to: whatever was picked outside the list. Picking a row here
  // highlights it elsewhere and leaves the list as it is.
  const [scope, setScope] = useState<string | null>(null);
  useEffect(() => {
    if (!selection?.event) setScope(selection?.key || null);
  }, [selection]);

  const slash = scope?.indexOf("/") ?? -1;
  const filter: RowFilter = {
    attempt_id: scope === null ? null : scope.slice(0, slash),
    driver_id: scope === null ? null : scope.slice(slash + 1),
    tool_use_id: null,
    kind: kind || null,
    level: level || null,
    failures,
    search,
  };
  const scroll = useRef<HTMLDivElement>(null);
  const atEnd = useRef(true);
  const top = useRef(0);
  const [range, setRange] = useState<[number, number]>([0, 0]);
  const key = run && invoke ? JSON.stringify([run, filter]) : "";
  const list = useWindow<RowDto>(key, graph?.events ?? 0, range, true, async (offset, limit) => {
    const r = await loadRows(invoke!, run!, filter, offset, limit);
    return { count: r.matched, items: r.rows };
  });
  const virtual = useVirtualizer({ count: list.count, getScrollElement: () => scroll.current, estimateSize: () => ROW, overscan: 10, useFlushSync: false });
  const items = virtual.getVirtualItems();
  const first = items[0]?.index ?? 0;
  const last = items[items.length - 1]?.index ?? 0;
  useEffect(() => setRange([first, last]), [first, last]);
  // Follow the tail while the reader is there.
  useEffect(() => {
    if (atEnd.current && list.count) virtual.scrollToIndex(list.count - 1, { align: "end" });
  }, [list.count, virtual]);

  return (
    <>
      <div className="timeline__bar">
        <input type="search" aria-label="Search events" placeholder="Search events" value={search} onChange={(e) => setSearch(e.target.value)} />
        <select aria-label="Event kind" value={kind} onChange={(e) => setKind(e.target.value)}>
          <option value="">all kinds</option>
          {KINDS.map((k) => <option key={k}>{k}</option>)}
        </select>
        <select aria-label="Evidence level" value={level} onChange={(e) => setLevel(e.target.value as Visibility | "")}>
          <option value="">all evidence</option>
          {LEVELS.map((l) => <option key={l}>{l}</option>)}
        </select>
        <label>
          <input type="checkbox" checked={failures} onChange={(e) => setFailures(e.target.checked)} /> failures only
        </label>
        {scope !== null && (
          <button type="button" className="chip" onClick={() => setScope(null)}>
            Driver {graph?.nodes.get(scope)?.role ?? scope.slice(slash + 1)} only, show all
          </button>
        )}
        <span role="status" className="muted">
          {list.count} {list.count === 1 ? "event" : "events"}
          {graph && list.count !== graph.events ? ` of ${graph.events}` : ""}
        </span>
      </div>
      {list.error && <p role="alert" className="timeline__error">{list.error}</p>}
      <div
        ref={scroll}
        className="timeline__scroll"
        role="grid"
        aria-label="Timeline of normalised events"
        aria-rowcount={list.count}
        onScroll={(e) => {
          const el = e.currentTarget;
          // Only a move up leaves the tail. The event of our own scroll arrives a frame late, and in
          // a fast run the box is no longer at the end by then.
          if (el.scrollHeight - el.scrollTop - el.clientHeight < ROW) atEnd.current = true;
          else if (el.scrollTop < top.current) atEnd.current = false;
          top.current = el.scrollTop;
        }}
      >
        <div className="timeline__space" style={{ height: virtual.getTotalSize() }}>
          {items.map((v) => {
            const row = list.item(v.index);
            const style = { transform: `translateY(${v.start}px)`, height: ROW };
            if (!row) return <div key={v.index} className="event muted" role="row" aria-rowindex={v.index + 1} style={style}>loading...</div>;
            const e = row.event;
            const driver = e.driver_id === null ? "" : keyOf(e.attempt_id, e.driver_id);
            const pick = () => select({ kind: "driver", key: driver, event: e.event_id });
            return (
              <div
                key={v.index}
                className="event"
                role="row"
                aria-rowindex={v.index + 1}
                aria-label={`Event ${e.position}, ${e.kind}`}
                aria-selected={selection?.event ? selection.event === e.event_id : driver !== "" && selection?.key === driver}
                data-failed={row.failed}
                data-origin={e.origin}
                tabIndex={0}
                style={style}
                onClick={pick}
                onKeyDown={(k) => {
                  if (k.key === "Enter" || k.key === " ") {
                    k.preventDefault();
                    pick();
                  }
                }}
              >
                <span role="gridcell">{e.position}</span>
                <span role="gridcell">{e.kind}{row.failed ? " !" : ""}{e.corroborates ? " (corroborates)" : ""}</span>
                <span role="gridcell">{e.driver_id?.slice(0, 12) ?? ""}</span>
                <span role="gridcell">{row.artifact === null ? row.note : <Artifact row={row} />}</span>
                <span role="gridcell">{e.visibility}</span>
                <span role="gridcell">{e.origin}</span>
              </div>
            );
          })}
        </div>
      </div>
    </>
  );
}
