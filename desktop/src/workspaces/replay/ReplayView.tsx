import { useEffect, useMemo, useState } from "react";
import type { ReplayDto } from "../../../../crates/busfactory-bridge/bindings/ReplayDto";
import { loadReplay, type Invoke } from "../../../../crates/busfactory-bridge/ts/bridge";
import { applyDelta } from "../../data/graph";
import { StateNotice } from "../../shell/StateNotice";
import { GraphView } from "../run/graph/GraphView";
import { TraceContext, type Selection } from "../trace/context";
import { Cell } from "./Cell";

const SPEEDS = [1, 4, 16, 64];
const seconds = (ms: number | null) => (ms === null ? "unknown time" : `${(ms / 1000).toFixed(1)} s`);

export function ReplayView({ run, invoke, jump = null }: { run: string | null; invoke: Invoke | null; jump?: { at: number } | null }) {
  // `null` is the end of what was recorded when it was asked for.
  const [at, setAt] = useState<number | null>(jump?.at ?? null);
  const [speed, setSpeed] = useState(1);
  const [playing, setPlaying] = useState(false);
  const [state, setState] = useState<ReplayDto | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selection, select] = useState<Selection | null>(null);

  useEffect(() => {
    if (!invoke || !run) return;
    let stale = false;
    loadReplay(invoke, run, at, speed).then(
      (r) => {
        if (stale) return;
        setState(r);
        setError(null);
      },
      (e) => {
        if (stale) return;
        setError(String(e instanceof Error ? e.message : e));
        setPlaying(false);
      },
    );
    return () => {
      stale = true;
    };
  }, [invoke, run, at, speed]);

  // The next frame waits as long as the recording did, over the speed.
  useEffect(() => {
    if (!playing || !state) return;
    // A reply for another cursor is still on its way.
    if (at !== null && state.cursor !== at) return;
    const next = state.next_cursor;
    if (next === null) {
      setPlaying(false);
      return;
    }
    const timer = setTimeout(() => setAt(next), state.wait_ms);
    return () => clearTimeout(timer);
  }, [playing, state, at]);

  // Somebody picked an event elsewhere: stop there.
  useEffect(() => {
    if (!jump) return;
    setPlaying(false);
    setAt(jump.at);
  }, [jump]);

  const graph = useMemo(() => (state ? applyDelta(null, state.graph) : null), [state]);

  if (!run || !invoke)
    return (
      <div className="panel">
        <StateNotice kind="empty" title="No run to replay">Pick a recorded run above.</StateNotice>
      </div>
    );
  if (!state)
    return (
      <div className="panel">
        {error ? <StateNotice kind="error" title="Cannot replay">{error}</StateNotice> : <StateNotice kind="empty" title="Loading the recording" />}
      </div>
    );

  const cursor = at === null ? state.cursor : at;
  const seek = (to: number) => {
    setPlaying(false);
    setAt(Math.max(0, Math.min(state.total, to)));
  };
  const play = () => {
    // Play at the end starts over.
    if (!playing && cursor >= state.total) setAt(0);
    else if (!playing) setAt(cursor);
    setPlaying(!playing);
  };

  return (
    <div className="replay__view">
      <p className="muted replay__note">{state.note}</p>
      {error && <p role="alert" className="timeline__error">{error}</p>}
      <div className="timeline__bar" role="toolbar" aria-label="Playback">
        <button type="button" className="chip" onClick={() => seek(cursor - 1)} disabled={cursor === 0}>Step back</button>
        <button type="button" className="chip" onClick={play} disabled={state.total === 0}>{playing ? "Pause" : "Play"}</button>
        <button type="button" className="chip" onClick={() => seek(cursor + 1)} disabled={cursor >= state.total}>Step forward</button>
        <input type="range" aria-label="Position in the recording" min={0} max={state.total} value={cursor} onChange={(e) => seek(Number(e.target.value))} />
        <label>
          Speed{" "}
          <select value={speed} onChange={(e) => setSpeed(Number(e.target.value))}>
            {SPEEDS.map((s) => (
              <option key={s} value={s}>{s}x</option>
            ))}
          </select>
        </label>
        <output className="muted">
          event {state.cursor} of {state.total}, {seconds(state.at_ms)} of {seconds(state.run_ms)}
        </output>
      </div>
      <div className="replay__graph">
        <TraceContext.Provider value={{ run, invoke, graph, selection, select }}>
          <GraphView />
        </TraceContext.Provider>
      </div>
      <div className="replay__tables">
        <table aria-label="Events up to the cursor">
          <thead>
            <tr><th>#</th><th>Event</th><th>Driver</th><th>Evidence</th><th>Note</th></tr>
          </thead>
          <tbody>
            {[...state.rows].reverse().map((r) => (
              <tr key={r.event.event_id}>
                <td>{r.event.position}</td>
                <td>{r.event.kind}{r.failed ? " (failed)" : ""}</td>
                <td>{r.event.driver_id ?? "none"}</td>
                <td>{r.event.visibility}</td>
                <td>{r.note}</td>
              </tr>
            ))}
          </tbody>
        </table>
        <table aria-label="Provenance">
          <thead>
            <tr><th>Provenance</th><th>Recorded</th></tr>
          </thead>
          <tbody>
            {state.provenance.map((r) => (
              <tr key={r.name}><th scope="row">{r.name}</th><Cell cell={r.a} /></tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}
