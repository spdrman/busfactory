import { useState } from "react";
import type { ControlsDto } from "../../../../crates/busfactory-bridge/bindings/ControlsDto";
import type { ScheduledRunDto } from "../../../../crates/busfactory-bridge/bindings/ScheduledRunDto";
import type { Answer } from "../../data/controls";
import { Control } from "./Control";

export interface RunActions {
  busy: boolean;
  start: (route: string, task: string) => void;
  resume: (run: string, answer: Answer | null) => void;
  cancel: (run: string) => void;
}

function StartForm({ view, actions }: { view: ControlsDto; actions: RunActions }) {
  const [chosen, setChosen] = useState("");
  const [task, setTask] = useState("");
  const route = view.routes.find((w) => w.name === chosen) ?? view.routes[0];
  if (!route)
    return <p className="muted">No routes in this project ({view.project}) or your user directory.</p>;
  const blocked = route.start_blocked ?? (task.trim() === "" ? "type the task first" : null);
  return (
    <form className="start" onSubmit={(e) => e.preventDefault()}>
      <label>
        Route
        <select value={route.name} onChange={(e) => setChosen(e.target.value)}>
          {view.routes.map((w) => (
            <option key={w.name} value={w.name}>
              {w.name} ({w.scope})
            </option>
          ))}
        </select>
      </label>
      <p className="muted">
        Project {view.project}. Runtimes: {route.runtimes.join(", ") || "unknown"}.
      </p>
      <label>
        Task
        <textarea rows={3} value={task} onChange={(e) => setTask(e.target.value)} />
      </label>
      <Control label="Start journey" blocked={blocked} busy={actions.busy} onClick={() => actions.start(route.name, task)} />
    </form>
  );
}

function RunCard({ run, actions }: { run: ScheduledRunDto; actions: RunActions }) {
  return (
    <article className="card" aria-label={`Journey ${run.route} ${run.id}`}>
      <h3>
        {run.route}: {run.state.replace(/_/g, " ")}
      </h3>
      <p className="muted">
        <code>{run.id}</code> {run.ours ? "running from this app" : run.live ? "running in another process" : "no process"}
      </p>
      {run.problem && <p role="alert" className="problem">{run.problem}</p>}
      <div className="controls">
        <Control label="Resume" blocked={run.resume_blocked} busy={actions.busy} onClick={() => actions.resume(run.id, null)} />
        <Control label="Cancel" blocked={run.cancel_blocked} busy={actions.busy} onClick={() => actions.cancel(run.id)} />
      </div>
      <ul className="stops">
        {run.stops.map((stop) => (
          <li key={stop.key}>
            <strong>{stop.key}</strong> {stop.status.replace(/_/g, " ")}
            {stop.detail && <span className="muted"> {stop.detail}</span>}
            {stop.holds.length > 0 && (
              <div className="held">
                <p>Approving {stop.key} will:</p>
                <ul>
                  {stop.holds.map((h) => (
                    <li key={h.id}>{h.text}</li>
                  ))}
                </ul>
                <Control
                  label={`Approve ${stop.key} once`}
                  blocked={run.answer_blocked}
                  busy={actions.busy}
                  onClick={() => actions.resume(run.id, { kind: "approve", stop: stop.key, holds: stop.holds.map((h) => h.id) })}
                />
                <p className="muted">There is no deny command. Leave it and the stop stays held.</p>
              </div>
            )}
            {stop.status === "requires_reconciliation" && (
              <div className="held">
                <p>{stop.key} may or may not have happened. Check, then say which.</p>
                {[true, false].map((applied) => (
                  <Control
                    key={String(applied)}
                    label={applied ? "It happened" : "It did not happen"}
                    blocked={run.answer_blocked}
                    busy={actions.busy}
                    onClick={() => actions.resume(run.id, { kind: "reconcile", stop: stop.key, applied })}
                  />
                ))}
              </div>
            )}
          </li>
        ))}
      </ul>
      <details>
        <summary>Jev routing decisions ({run.decisions.length})</summary>
        <table>
          <thead>
            <tr>
              <th>Stop</th>
              <th>Reason</th>
              <th>Runtime</th>
              <th>Mode</th>
              <th>Decided by</th>
              <th>Evidence</th>
            </tr>
          </thead>
          <tbody>
            {run.decisions.map((d, i) => (
              <tr key={i}>
                <td>{d.stop ?? "journey"}</td>
                <td>{d.reason_code}</td>
                <td>{d.runtime ?? "none"}</td>
                <td>{d.mode ?? "none"}</td>
                <td>{d.source}</td>
                <td>{d.evidence.join(", ")}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </details>
    </article>
  );
}

export function RunsView({ view, actions }: { view: ControlsDto; actions: RunActions }) {
  return (
    <>
      <section aria-label="Start a journey">
        <h2>Start a journey</h2>
        <StartForm view={view} actions={actions} />
        <ul>
          {view.launches.map((l, i) => (
            <li key={i}>
              {l.route}: {l.running ? "running" : `ended with exit code ${l.exit_code ?? "none (signal)"}`}
              {l.message && <span className="problem"> {l.message}</span>}
            </li>
          ))}
        </ul>
      </section>
      <section aria-label="Scheduled journeys">
        <h2>Scheduled journeys</h2>
        {view.runs.length === 0 && <p className="muted">No journeys yet.</p>}
        {view.runs.map((run) => (
          <RunCard key={run.id} run={run} actions={actions} />
        ))}
      </section>
      <section aria-label="Worktrees">
        <h2>Worktrees</h2>
        {view.worktrees.length === 0 && <p className="muted">No isolated attempt has left a worktree.</p>}
        <ul>
          {view.worktrees.map((w) => (
            <li key={`${w.session}/${w.run}`}>
              Session <code>{w.session}</code>, shift <code>{w.run}</code>: <span className="muted">{w.review}</span>
            </li>
          ))}
        </ul>
      </section>
    </>
  );
}
