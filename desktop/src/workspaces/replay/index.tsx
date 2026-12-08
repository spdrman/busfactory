// Replay and Compare workspace (#314): a recorded run played back event by event, and two recorded
// runs side by side. Both are reads of what was recorded; nothing here starts a model or a tool.
import { useState } from "react";
import type { RunDto } from "../../../../crates/aibus-bridge/bindings/RunDto";
import type { Invoke } from "../../../../crates/aibus-bridge/ts/bridge";
import { useTrace } from "../trace/context";
import { CompareView } from "./CompareView";
import { ReplayView } from "./ReplayView";

export function ReplayWorkspace({ runs, recorded }: { runs: RunDto[]; recorded: Invoke | null }) {
  const { run, invoke } = useTrace();
  const [tab, setTab] = useState<"replay" | "compare">("replay");
  return (
    <div className="replay">
      <div className="timeline__views" role="group" aria-label="Replay or compare">
        {(["replay", "compare"] as const).map((t) => (
          <button key={t} type="button" className="chip" aria-pressed={tab === t} onClick={() => setTab(t)}>
            {t === "replay" ? "Replay" : "Compare"}
          </button>
        ))}
      </div>
      {/* Both stay mounted so a switch keeps the cursor and the picked runs. */}
      <div className="replay__body" hidden={tab !== "replay"}>
        <ReplayView key={run ?? ""} run={run} invoke={invoke} />
      </div>
      <div className="replay__body" hidden={tab !== "compare"}>
        <CompareView runs={runs} invoke={recorded} />
      </div>
    </div>
  );
}
