import { Button } from "@sharedui/react-primitives";
import type { RunSource } from "./useRunSource";

// Always on screen: says whether what is shown is the recorded fixture or a run from this machine.
// There is deliberately no control that pretends to start a live one.
export function ProvenanceBanner({ from }: { from: RunSource }) {
  const { source, run, replay, runs, error } = from;
  return (
    <div className="banner">
      <span role="status">
        {source === "fixture" && replay ? (
          <>
            <strong>Fixture</strong> {replay.label}. Capture {replay.capture}, Claude Code {replay.cli_version}.
          </>
        ) : source === "runs" ? (
          <>
            <strong>Recorded run</strong> {run}, read from this machine's traces.
          </>
        ) : (
          (error ?? "Starting...")
        )}
      </span>
      <label>
        Run{" "}
        <select aria-label="Recorded runs" value={source === "runs" ? (run ?? "") : ""} onFocus={() => void from.refresh()} onChange={(e) => e.target.value && from.open(e.target.value)}>
          <option value="">{runs.length ? "pick a recorded run" : "no recorded runs"}</option>
          {runs.map((r) => (
            <option key={r.id} value={r.id}>
              {r.id} ({r.state}, {r.drivers} drivers)
            </option>
          ))}
        </select>
      </label>
      <Button variant="primary" size="sm" onClick={() => void from.replayFixture()}>Replay fixture</Button>
      {error && source && <span>{error}</span>}
    </div>
  );
}
