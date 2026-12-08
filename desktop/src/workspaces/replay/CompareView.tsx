import { useState } from "react";
import type { ComparisonDto } from "../../../../crates/aibus-bridge/bindings/ComparisonDto";
import type { RunDto } from "../../../../crates/aibus-bridge/bindings/RunDto";
import { loadComparison, type Invoke } from "../../../../crates/aibus-bridge/ts/bridge";
import { StateNotice } from "../../shell/StateNotice";
import { Cell } from "./Cell";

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
      {result && (
        <>
          <p role="status">{result.verdict}</p>
          {result.caveats.map((c) => (
            <p key={c} role="alert" className="timeline__error">{c}</p>
          ))}
          {result.sections.map((s) => (
            <table key={s.title}>
              <caption>{s.title}</caption>
              <thead>
                <tr><th>Fact</th><th>A: {result.a}</th><th>B: {result.b}</th><th>{s.title === "Environment" ? "Verdict" : "B minus A"}</th></tr>
              </thead>
              <tbody>
                {s.rows.map((r) => (
                  <tr key={r.name}>
                    <th scope="row">{r.name}</th>
                    <Cell cell={r.a} />
                    <Cell cell={r.b} />
                    {r.verdict ? <td>{r.verdict}</td> : <Cell cell={r.change} />}
                  </tr>
                ))}
              </tbody>
            </table>
          ))}
        </>
      )}
    </div>
  );
}
