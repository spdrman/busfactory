import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useRef, useState } from "react";
import type { SpanDto } from "../../../../crates/busfactory-bridge/bindings/SpanDto";
import { loadSpans } from "../../../../crates/busfactory-bridge/ts/bridge";
import { keyOf } from "../../data/graph";
import { useWindow } from "../../data/useWindow";
import { useTrace } from "./context";

const ROW = 24;

export function Waterfall() {
  const { run, invoke, graph, selection, select } = useTrace();
  const [collapsed, setCollapsed] = useState<string[]>([]);
  const [runMs, setRunMs] = useState(0);
  const [range, setRange] = useState<[number, number]>([0, 0]);
  const scroll = useRef<HTMLDivElement>(null);
  const key = run && invoke ? JSON.stringify([run, collapsed]) : "";
  const list = useWindow<SpanDto>(key, graph?.events ?? 0, range, false, async (offset, limit) => {
    const r = await loadSpans(invoke!, run!, collapsed, offset, limit, null);
    setRunMs(r.run_ms);
    return { count: r.total, items: r.spans };
  });
  const virtual = useVirtualizer({ count: list.count, getScrollElement: () => scroll.current, estimateSize: () => ROW, overscan: 10, useFlushSync: false });
  const items = virtual.getVirtualItems();
  const first = items[0]?.index ?? 0;
  const last = items[items.length - 1]?.index ?? 0;
  useEffect(() => setRange([first, last]), [first, last]);

  // A driver picked elsewhere is scrolled to, once; a pick in this view is already on screen, and
  // folding a subtree afterwards must not drag the view back.
  const picked = selection?.key || null;
  const shown = useRef<string | null>(null);
  const folded = useRef(collapsed);
  folded.current = collapsed;
  const ready = list.count > 0;
  useEffect(() => {
    if (!ready || !run || !invoke || shown.current === picked) return;
    shown.current = picked;
    if (!picked) return;
    void loadSpans(invoke, run, folded.current, 0, 1, picked).then((r) => {
      if (shown.current === picked && r.reveal !== null) virtual.scrollToIndex(r.reveal, { align: "center" });
    }, () => {});
  }, [picked, ready, run, invoke, virtual]);

  const share = (ms: number) => (runMs ? (ms / runMs) * 100 : 0);
  return (
    <>
      <div className="timeline__bar">
        <span role="status" className="muted">{list.count} rows over {(runMs / 1000).toFixed(3)} s on busfactory's clock</span>
      </div>
      {list.error && <p role="alert" className="timeline__error">{list.error}</p>}
      <div ref={scroll} className="timeline__scroll" role="treegrid" aria-label="Waterfall of drivers, tools and driver_handoffs" aria-rowcount={list.count}>
        <div className="timeline__space" style={{ height: virtual.getTotalSize() }}>
          {items.map((v) => {
            const s = list.item(v.index);
            const style = { transform: `translateY(${v.start}px)`, height: ROW };
            if (!s) return <div key={v.index} className="span muted" role="row" aria-rowindex={v.index + 1} style={style}>loading...</div>;
            const driver = s.driver_id === null ? "" : keyOf(s.attempt_id, s.driver_id);
            const mine = driver !== "" && driver === picked;
            const pick = () => {
              shown.current = driver || null;
              // A driver bar picks the driver (the event list narrows to it); the others pick their event.
              select({ kind: "driver", key: driver, event: s.kind === "driver" ? undefined : (s.event_id ?? undefined) });
            };
            const open = s.end_ms === null;
            const from = s.start_ms ?? 0;
            return (
              <div
                key={v.index}
                className="span"
                role="row"
                aria-rowindex={v.index + 1}
                aria-level={s.depth + 1}
                aria-expanded={s.kind === "driver" && s.children > 0 ? !s.collapsed : undefined}
                aria-selected={mine}
                aria-label={`${s.kind} ${s.label}, ${s.status}, ${s.duration}`}
                data-kind={s.kind}
                data-failed={s.failed}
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
                <span className="span__name" role="gridcell" style={{ paddingInlineStart: s.depth * 14 }}>
                  {s.kind === "driver" && s.children > 0 && (
                    <button
                      type="button"
                      className="chip"
                      aria-label={`${s.collapsed ? "Expand" : "Collapse"} ${s.label}`}
                      onKeyDown={(e) => e.stopPropagation()}
                      onClick={(e) => {
                        e.stopPropagation();
                        setCollapsed((c) => (s.collapsed ? c.filter((k) => k !== driver) : [...c, driver]));
                      }}
                    >
                      {s.collapsed ? "+" : "−"}
                    </button>
                  )}
                  {s.label}
                  {s.failed ? " (failed)" : ""}
                </span>
                <span className="span__track" role="gridcell" aria-hidden="true">
                  {s.start_ms !== null && (
                    <span className="span__bar" data-open={open} style={{ left: `${share(from)}%`, width: `${share((s.end_ms ?? runMs) - from)}%` }} />
                  )}
                </span>
                <span role="gridcell">{s.duration}</span>
              </div>
            );
          })}
        </div>
      </div>
    </>
  );
}
