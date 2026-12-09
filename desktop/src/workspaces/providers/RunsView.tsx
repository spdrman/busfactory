import { useState } from "react";
import type { ControlsDto } from "../../../../crates/busfactory-bridge/bindings/ControlsDto";
import type { ScheduledRunDto } from "../../../../crates/busfactory-bridge/bindings/ScheduledRunDto";
import type { Answer } from "../../data/controls";
import { Control } from "./Control";

export interface RunActions {
  busy: boolean;
  start: (workflow: string, task: string) => void;
  resume: (run: string, answer: Answer | null) => void;
  cancel: (run: string) => void;
}

function StartForm({ view, actions }: { view: ControlsDto; actions: RunActions }) {
  const [chosen, setChosen] = useState("");
  const [task, setTask] = useState("");
  const workflow = view.workflows.find((w) => w.name === chosen) ?? view.workflows[0];
  if (!workflow)
    return <p className="muted">No workflows in this project ({view.project}) or your user directory.</p>;
  const blocked = workflow.start_blocked ?? (task.trim() === "" ? "type the task first" : null);
  return (
    <form className="start" onSubmit={(e) => e.preventDefault()}>
      <label>
        Workflow
        <select value={workflow.name} onChange={(e) => setChosen(e.target.value)}>
          {view.workflows.map((w) => (
            <option key={w.name} value={w.name}>
              {w.name} ({w.scope})
            </option>
          ))}
        </select>
      </label>
      <p className="muted">
        Project {view.project}. Runtimes: {workflow.runtimes.join(", ") || "unknown"}.
      </p>
      <label>
        Task
        <textarea rows={3} value={task} onChange={(e) => setTask(e.target.value)} />
      </label>
      <Control label="Start run" blocked={blocked} busy={actions.busy} onClick={() => actions.start(workflow.name, task)} />
    </form>
  );
}

function RunCard({ run, actions }: { run: ScheduledRunDto; actions: RunActions }) {
  return (
    <article className="card" aria-label={`Run ${run.workflow} ${run.id}`}>
      <h3>
        {run.workflow}: {run.state.replace(/_/g, " ")}
      </h3>
      <p className="muted">
        <code>{run.id}</code> {run.ours ? "running from this app" : run.live ? "running in another process" : "no process"}
      </p>
      {run.problem && <p role="alert" className="problem">{run.problem}</p>}
      <div className="controls">
        <Control label="Resume" blocked={run.resume_blocked} busy={actions.busy} onClick={() => actions.resume(run.id, null)} />
        <Control label="Cancel" blocked={run.cancel_blocked} busy={actions.busy} onClick={() => actions.cancel(run.id)} />
      </div>
      <ul className="steps">
        {run.steps.map((step) => (
          <li key={step.key}>
            <strong>{step.key}</strong> {step.status.replace(/_/g, " ")}
            {step.detail && <span className="muted"> {step.detail}</span>}
            {step.holds.length > 0 && (
              <div className="held">
                <p>Approving {step.key} will:</p>
                <ul>
                  {step.holds.map((h) => (
                    <li key={h.id}>{h.text}</li>
                  ))}
                </ul>
                <Control
                  label={`Approve ${step.key} once`}
                  blocked={run.answer_blocked}
                  busy={actions.busy}
                  onClick={() => actions.resume(run.id, { kind: "approve", step: step.key, holds: step.holds.map((h) => h.id) })}
                />
                <p className="muted">There is no deny command. Leave it and the step stays held.</p>
              </div>
            )}
            {step.status === "requires_reconciliation" && (
              <div className="held">
                <p>{step.key} may or may not have happened. Check, then say which.</p>
                {[true, false].map((applied) => (
                  <Control
                    key={String(applied)}
                    label={applied ? "It happened" : "It did not happen"}
                    blocked={run.answer_blocked}
                    busy={actions.busy}
                    onClick={() => actions.resume(run.id, { kind: "reconcile", step: step.key, applied })}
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
              <th>Step</th>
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
                <td>{d.step ?? "run"}</td>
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
      <section aria-label="Start a run">
        <h2>Start a run</h2>
        <StartForm view={view} actions={actions} />
        <ul>
          {view.launches.map((l, i) => (
            <li key={i}>
              {l.workflow}: {l.running ? "running" : `ended with exit code ${l.exit_code ?? "none (signal)"}`}
              {l.message && <span className="problem"> {l.message}</span>}
            </li>
          ))}
        </ul>
      </section>
      <section aria-label="Scheduled runs">
        <h2>Scheduled runs</h2>
        {view.runs.length === 0 && <p className="muted">No runs yet.</p>}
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
              Session <code>{w.session}</code>, run <code>{w.run}</code>: <span className="muted">{w.review}</span>
            </li>
          ))}
        </ul>
      </section>
    </>
  );
}
