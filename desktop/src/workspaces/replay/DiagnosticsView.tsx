import { useEffect, useState } from "react";
import type { ComparisonDto } from "../../../../crates/busfactory-bridge/bindings/ComparisonDto";
import type { DiagnosticsDto } from "../../../../crates/busfactory-bridge/bindings/DiagnosticsDto";
import type { RunDto } from "../../../../crates/busfactory-bridge/bindings/RunDto";
import { loadComparison, loadDiagnostics, type Invoke } from "../../../../crates/busfactory-bridge/ts/bridge";
import { StateNotice } from "../../shell/StateNotice";
import { ComparisonReport } from "./ComparisonReport";

const message = (e: unknown) => String(e instanceof Error ? e.message : e);

interface Props {
  run: string | null;
  invoke: Invoke | null;
  runs: RunDto[];
  recorded: Invoke | null;
  /** Shows the recording just after the event at this position. */
  show: (position: number) => void;
}

// Rejecting is a note this view keeps for itself: nothing is sent, written or changed.
export function DiagnosticsView({ run, invoke, runs, recorded, show }: Props) {
  const [found, setFound] = useState<DiagnosticsDto | null>(null);
  const [rejected, setRejected] = useState<ReadonlySet<string>>(new Set());
  const [candidate, setCandidate] = useState("");
  const [result, setResult] = useState<ComparisonDto | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);

  useEffect(() => {
    if (!invoke || !run) return;
    let stale = false;
    loadDiagnostics(invoke, run).then(
      (d) => {
        if (stale) return;
        setFound(d);
        setError(null);
      },
      (e) => !stale && setError(message(e)),
    );
    return () => {
      stale = true;
    };
  }, [invoke, run, reload]);

  if (!run || !invoke)
    return (
      <div className="panel">
        <StateNotice kind="empty" title="No run to diagnose">Pick a recorded run above.</StateNotice>
      </div>
    );
  if (!found)
    return (
      <div className="panel">
        {error ? <StateNotice kind="error" title="Cannot diagnose">{error}</StateNotice> : <StateNotice kind="empty" title="Reading the recording" />}
      </div>
    );

  const kept = found.suggestions.filter((s) => !rejected.has(s.id));
  const dropped = found.suggestions.length - kept.length;
  const isRecorded = recorded !== null && runs.some((r) => r.id === run);
  const compare = async () => {
    if (!recorded) return;
    try {
      setResult(await loadComparison(recorded, run, candidate));
      setError(null);
    } catch (e) {
      setResult(null);
      setError(message(e));
    }
  };

  return (
    <div className="panel">
      <p className="muted">{found.note}</p>
      <p>{found.evaluation}</p>
      {error && <p role="alert" className="timeline__error">{error}</p>}
      <div className="timeline__bar" role="toolbar" aria-label="Suggestions">
        <button type="button" className="chip" onClick={() => setReload(reload + 1)}>Look again</button>
        {dropped > 0 && (
          <button type="button" className="chip" onClick={() => setRejected(new Set())}>Restore {dropped} rejected</button>
        )}
        <span className="muted">{found.suggestions.length} of {found.total} suggestions loaded</span>
      </div>
      {found.total === 0 && (
        <StateNotice kind="empty" title="No suggestions">Nothing in this recording matches a pattern. That does not say the run is good.</StateNotice>
      )}
      {kept.map((s) => (
        <article key={s.id} className="diagnosis" aria-label={s.title}>
          <h3>{s.title}</h3>
          <p>{s.observation}</p>
          <p>To try, for {s.direction}: {s.suggestion}</p>
          <p className="muted">{s.confidence}</p>
          <p className="muted">{s.limitation}</p>
          <p className="muted">{s.evidence.length} of {s.evidence_total} events shown:</p>
          <ul>
            {s.evidence.map((r) => (
              <li key={r.event.event_id}>
                <button type="button" className="chip" onClick={() => show(r.event.position)}>
                  event {r.event.position}: {r.event.kind} {r.note}
                </button>
              </li>
            ))}
          </ul>
          <button type="button" className="chip" onClick={() => setRejected(new Set(rejected).add(s.id))}>Reject</button>
        </article>
      ))}
      <h3>Try one</h3>
      {isRecorded ? (
        <div className="timeline__bar" role="toolbar" aria-label="Compare a candidate">
          <label>
            Candidate run{" "}
            <select value={candidate} onChange={(e) => { setCandidate(e.target.value); setResult(null); }}>
              <option value="">pick a run</option>
              {runs.filter((r) => r.id !== run).map((r) => (
                <option key={r.id} value={r.id}>{r.id} ({r.state})</option>
              ))}
            </select>
          </label>
          <button type="button" className="chip" disabled={!candidate} onClick={() => void compare()}>Compare with this run</button>
        </div>
      ) : (
        <p className="muted">This one is not one of the recorded runs, so it cannot be a baseline.</p>
      )}
      {result && <ComparisonReport result={result} />}
    </div>
  );
}
