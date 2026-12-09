import { useState } from "react";
import type { ComparisonDto } from "../../../../crates/busfactory-bridge/bindings/ComparisonDto";
import type { RunDto } from "../../../../crates/busfactory-bridge/bindings/RunDto";
import { loadComparison, type Invoke } from "../../../../crates/busfactory-bridge/ts/bridge";
import { StateNotice } from "../../shell/StateNotice";
import { ComparisonReport } from "./ComparisonReport";

export function CompareView({ runs, invoke }: { runs: RunDto[]; invoke: Invoke | null }) {
  const [a, setA] = useState("");
  const [b, setB] = useState("");
  const [result, setResult] = useState<ComparisonDto | null>(null);
  const [error, setError] = useState<string | null>(null);

  const compare = async () => {
    if (!invoke) return;
    try {
      setResult(await loadComparison(invoke, a, b));
      setError(null);
    } catch (e) {
      setResult(null);
      setError(String(e instanceof Error ? e.message : e));
    }
  };
  const pick = (label: string, value: string, set: (v: string) => void) => (
    <label>
      {label}{" "}
      <select value={value} onChange={(e) => set(e.target.value)}>
        <option value="">pick a run</option>
        {runs.map((r) => (
          <option key={r.id} value={r.id}>{r.id} ({r.state})</option>
        ))}
      </select>
    </label>
  );

  if (!invoke || runs.length === 0)
    return (
      <div className="panel">
        <StateNotice kind="empty" title="No recorded runs">Comparing needs recorded runs. Record one, then look again.</StateNotice>
      </div>
    );
  return (
    <div className="panel">
      <div className="timeline__bar" role="toolbar" aria-label="Runs to compare">
        {pick("Run A", a, setA)}
        {pick("Run B", b, setB)}
        <button type="button" className="chip" disabled={!a || !b} onClick={() => void compare()}>Compare</button>
      </div>
      {error && <p role="alert" className="timeline__error">{error}</p>}
      {result && <ComparisonReport result={result} />}
    </div>
  );
}
