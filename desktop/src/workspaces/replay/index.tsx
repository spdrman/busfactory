// Replay and Compare workspace (#314): a recorded run played back event by event, two recorded
// runs side by side, and what a recording suggests trying (#315). All reads of what was recorded;
// nothing here starts a model or a tool, or changes a workflow.
import { useState } from "react";
import type { RunDto } from "../../../../crates/busfactory-bridge/bindings/RunDto";
import type { Invoke } from "../../../../crates/busfactory-bridge/ts/bridge";
import { useTrace } from "../trace/context";
import { CompareView } from "./CompareView";
import { DiagnosticsView } from "./DiagnosticsView";
import { ReplayView } from "./ReplayView";

const TABS = { replay: "Replay", compare: "Compare", diagnostics: "Diagnostics" };
type Tab = keyof typeof TABS;

export function ReplayWorkspace({ runs, recorded }: { runs: RunDto[]; recorded: Invoke | null }) {
  const { run, invoke } = useTrace();
  const [tab, setTab] = useState<Tab>("replay");
  // Diagnostics read the whole run, so they wait until somebody asks.
  const [diagnosing, setDiagnosing] = useState(false);
  // An event picked as evidence, for the replay to seek to.
  const [jump, setJump] = useState<{ run: string; at: number } | null>(null);
  const open = (t: Tab) => {
    setTab(t);
    if (t === "diagnostics") setDiagnosing(true);
  };
  return (
    <div className="replay">
      <div className="timeline__views" role="group" aria-label="Replay, compare or diagnose">
        {(Object.keys(TABS) as Tab[]).map((t) => (
          <button key={t} type="button" className="chip" aria-pressed={tab === t} onClick={() => open(t)}>
            {TABS[t]}
          </button>
        ))}
      </div>
      {/* All stay mounted so a switch keeps the cursor, the picked runs and the rejections. */}
      <div className="replay__body" hidden={tab !== "replay"}>
        <ReplayView key={run ?? ""} run={run} invoke={invoke} jump={jump?.run === run ? jump : null} />
      </div>
      <div className="replay__body" hidden={tab !== "compare"}>
        <CompareView runs={runs} invoke={recorded} />
      </div>
      <div className="replay__body" hidden={tab !== "diagnostics"}>
        {diagnosing && (
          <DiagnosticsView
            key={run ?? ""}
            run={run}
            invoke={invoke}
            runs={runs}
            recorded={recorded}
            show={(at) => {
              if (run) setJump({ run, at });
              setTab("replay");
            }}
          />
        )}
      </div>
    </div>
  );
}
