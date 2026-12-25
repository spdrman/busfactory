import { useState } from "react";
import { loadPref, savePref } from "../../shell/prefs";
import { EventList } from "./EventList";
import { Waterfall } from "./Waterfall";

const VIEWS = { events: "Events", waterfall: "Waterfall" } as const;
type ViewName = keyof typeof VIEWS;

export function TimelineView() {
  const [view, setView] = useState<ViewName>(() => loadPref("trace.timeline", "events", (v): v is ViewName => v === "events" || v === "waterfall"));
  return (
    <div className="timeline">
      <div className="timeline__views" role="group" aria-label="Timeline view">
        {(Object.keys(VIEWS) as ViewName[]).map((v) => (
          <button
            key={v}
            type="button"
            className="chip"
            aria-pressed={view === v}
            onClick={() => {
              setView(v);
              savePref("trace.timeline", v);
            }}
          >
            {VIEWS[v]}
          </button>
        ))}
      </div>
      {view === "events" ? <EventList /> : <Waterfall />}
    </div>
  );
}
