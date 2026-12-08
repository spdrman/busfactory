// Workflow workspace: the designer (#309). It edits a draft; Rust says what is wrong with it, what
// saving would change in the file, and writes it. Nothing here runs a workflow.
import { useCallback, useEffect, useState } from "react";
import type { AgentChoice } from "../../../../crates/aibus-bridge/bindings/AgentChoice";
import type { CheckDto } from "../../../../crates/aibus-bridge/bindings/CheckDto";
import type { DesignerReply } from "../../../../crates/aibus-bridge/bindings/DesignerReply";
import type { Draft } from "../../../../crates/aibus-bridge/bindings/Draft";
import type { WorkflowEntry } from "../../../../crates/aibus-bridge/bindings/WorkflowEntry";
import type { WorkflowRef } from "../../../../crates/aibus-bridge/bindings/WorkflowRef";
import type { WorkflowScope } from "../../../../crates/aibus-bridge/bindings/WorkflowScope";
import type { Invoke } from "../../../../crates/aibus-bridge/ts/bridge";
import { inTauri } from "../../data/ipc";
import { StateNotice } from "../../shell/StateNotice";
import { addStep, ask, keys, moveStep, newDraft, removeStep, tauriDesigner } from "./designer";
import { StepInspector, WorkflowInspector } from "./Inspector";
import { PlanGraph } from "./PlanGraph";

type Checked = Extract<DesignerReply, { kind: "checked" }>;
interface Open {
  /** The workflow it came from; null for a new one. */
  from: WorkflowRef | null;
  scope: WorkflowScope;
  name: string;
  draft: Draft;
}

export function WorkflowWorkspace({ invoke = inTauri() ? tauriDesigner : null }: { invoke?: Invoke | null }) {
  if (!invoke)
    return (
      <StateNotice kind="empty" title="No workflow open">
        The workflow designer reads and writes files through the desktop app.
      </StateNotice>
    );
  return <Designer invoke={invoke} />;
}

function Designer({ invoke }: { invoke: Invoke }) {
  const [workflows, setWorkflows] = useState<WorkflowEntry[]>([]);
  const [agents, setAgents] = useState<AgentChoice[]>([]);
  const [project, setProject] = useState<string | null>(null);
  const [open, setOpen] = useState<Open | null>(null);
  const [selected, setSelected] = useState(0);
  const [checked, setChecked] = useState<Checked | null>(null);
  const [opened, setOpened] = useState<CheckDto | null>(null);
  const [reviewing, setReviewing] = useState(false);
  const [allowGates, setAllowGates] = useState(false);
  const [message, setMessage] = useState("");
  const [error, setError] = useState<string | null>(null);

  const attempt = useCallback(async (what: () => Promise<void>) => {
    try {
      setError(null);
      await what();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  }, []);

  const refresh = useCallback(
    () =>
      attempt(async () => {
        const list = await ask(invoke, { op: "list" }, "listing");
        setWorkflows(list.workflows);
        setAgents(list.agents);
        setProject(list.project);
      }),
    [attempt, invoke],
  );
  useEffect(() => void refresh(), [refresh]);

  const show = (next: Open) => {
    setOpen(next);
    setSelected(0);
    setChecked(null);
    setOpened(null);
    setReviewing(false);
    setMessage("");
  };
  const load = (from: WorkflowRef) =>
    attempt(async () => {
      const reply = await ask(invoke, { op: "open", from }, "opened");
      show({ from, scope: from.scope, name: from.name, draft: reply.draft });
      setOpened(reply.check);
    });

  // Every edit is checked by Rust, and an answer for an older draft is dropped.
  useEffect(() => {
    if (!open) return;
    let stale = false;
    setChecked(null);
    setAllowGates(false);
    const timer = setTimeout(() => {
      ask(invoke, { op: "check", to: { scope: open.scope, name: open.name }, from: open.from, draft: open.draft }, "checked").then(
        (reply) => {
          if (stale) return;
          setError(null);
          setChecked(reply);
        },
        (e: Error) => !stale && setError(e.message),
      );
    }, 150);
    return () => {
      stale = true;
      clearTimeout(timer);
    };
  }, [invoke, open]);

  const change = useCallback((draft: Draft) => {
    setMessage("");
    setOpen((o) => o && { ...o, draft });
  }, []);

  const save = () =>
    attempt(async () => {
      if (!open || !checked) return;
      const to = { scope: open.scope, name: open.name };
      await ask(invoke, { op: "save", to, from: open.from, draft: open.draft, expected: checked.current, allow_gates: allowGates }, "saved");
      const reply = await ask(invoke, { op: "open", from: to }, "opened");
      show({ from: to, scope: to.scope, name: to.name, draft: reply.draft });
      setOpened(reply.check);
      setMessage(`Saved ${to.name}.`);
      await refresh();
    });

  const check = checked?.check ?? opened;
  const changed = checked?.diff.some((l) => l.change !== "same") ?? false;
  const saved = open?.from && open.from.name === open.name && open.from.scope === open.scope && !changed;
  const names = open ? keys(open.draft.steps) : [];
  const firstAgent = agents.find((a) => a.name === "general")?.name ?? agents[0]?.name ?? "general";

  return (
    <div className="designer">
      <div className="graph__bar" role="toolbar" aria-label="Workflow files">
        <label>
          Open{" "}
          <select
            value=""
            onChange={(e) => {
              const w = workflows[Number(e.target.value)];
              if (w) void load(w.at);
            }}
          >
            <option value="">choose a workflow</option>
            {workflows.map((w, i) => (
              <option key={`${w.at.scope}/${w.at.name}`} value={i}>
                {w.at.name} ({w.at.scope}
                {w.bundle ? `, ${w.bundle}` : ""}
                {w.error ? ", has errors" : ""})
              </option>
            ))}
          </select>
        </label>
        <button type="button" className="chip" onClick={() => show({ from: null, scope: project ? "project" : "user", name: "new-workflow", draft: newDraft(firstAgent) })}>
          New
        </button>
        <label>
          Import bundle{" "}
          <input
            type="file"
            accept=".aibus"
            onChange={(e) => {
              const file = e.target.files?.[0];
              e.target.value = "";
              if (file)
                void attempt(async () => {
                  const bytes = Array.from(new Uint8Array(await file.arrayBuffer()));
                  const reply = await ask(invoke, { op: "import", scope: project ? "project" : "user", bytes }, "imported");
                  setMessage(`Imported ${reply.files.join(", ")}.`);
                  await refresh();
                });
            }}
          />
        </label>
        {open && (
          <>
            <label>
              Name <input value={open.name} onChange={(e) => setOpen({ ...open, name: e.target.value })} />
            </label>
            <label>
              Save to{" "}
              <select value={open.scope} onChange={(e) => setOpen({ ...open, scope: e.target.value as WorkflowScope })}>
                {project && <option value="project">project ({project})</option>}
                <option value="user">user</option>
              </select>
            </label>
            <button type="button" className="chip" disabled={!checked || !changed} onClick={() => setReviewing(true)}>
              Review changes
            </button>
            <button
              type="button"
              className="chip"
              disabled={!saved}
              onClick={() =>
                void attempt(async () => {
                  const reply = await ask(invoke, { op: "export", from: open.from! }, "exported");
                  setMessage(`Exported to ${reply.file}.`);
                })
              }
            >
              Export bundle
            </button>
          </>
        )}
        <span role="status" className="muted">
          {message}
        </span>
      </div>
      {error && (
        <p role="alert" className="designer__error">
          {error}
        </p>
      )}
      {!open ? (
        <StateNotice kind="empty" title="No workflow open">
          Open a workflow or start a new one. Recorded runs are under Run and Trace.
        </StateNotice>
      ) : (
        <>
          <p className="designer__planned">
            <strong>Planned workflow.</strong> Nothing here has run. Recorded runs are under Run and Trace.
            {check?.plan_only_because ? ` Plan only: ${check.plan_only_because}` : ""}
          </p>
          <div className="designer__body">
            <div className="designer__steps">
              <ol aria-label="Steps">
                {names.map((name, i) => (
                  <li key={i}>
                    <button type="button" className="chip" aria-pressed={i === selected} onClick={() => setSelected(i)}>
                      {name}
                    </button>
                    <button type="button" className="chip" aria-label={`Move ${name} up`} disabled={i === 0} onClick={() => (change(moveStep(open.draft, i, -1)), setSelected(i - 1))}>
                      ↑
                    </button>
                    <button type="button" className="chip" aria-label={`Move ${name} down`} disabled={i === names.length - 1} onClick={() => (change(moveStep(open.draft, i, 1)), setSelected(i + 1))}>
                      ↓
                    </button>
                    <button type="button" className="chip" aria-label={`Delete ${name}`} disabled={names.length === 1} onClick={() => (change(removeStep(open.draft, i)), setSelected(0))}>
                      ×
                    </button>
                  </li>
                ))}
              </ol>
              <button type="button" className="chip" onClick={() => (change(addStep(open.draft, firstAgent)), setSelected(names.length))}>
                Add step
              </button>
              <button type="button" className="chip" onClick={() => change({ ...open.draft, steps: open.draft.steps.map((s) => ({ ...s, position: null })) })}>
                Re-layout
              </button>
              <section aria-label="Validation">
                <h3>Validation</h3>
                {!check ? (
                  <p className="muted">Checking...</p>
                ) : (
                  <>
                    <p>
                      {check.errors.length ? `${check.errors.length} errors` : "Valid"}, {check.warnings.length} warnings
                    </p>
                    <ul>
                      {[...check.errors.map((f) => ["error", f] as const), ...check.warnings.map((f) => ["warning", f] as const)].map(([level, f], i) => (
                        <li key={i} data-level={level}>
                          {level}: {f.step ? `step ${f.step}: ` : ""}
                          {f.message}
                        </li>
                      ))}
                      {check.notes.map((n) => (
                        <li key={n} className="muted">
                          note: {n}
                        </li>
                      ))}
                    </ul>
                  </>
                )}
              </section>
            </div>
            <PlanGraph draft={open.draft} check={check} selected={selected} onSelect={setSelected} onChange={change} />
            <div className="designer__inspector">
              {reviewing && checked ? (
                <section aria-label="Review changes">
                  <h3>
                    Changes to {open.scope}/{open.name}.toml
                  </h3>
                  <pre className="designer__diff">
                    {checked.diff.map((l, i) => (
                      <span key={i} data-change={l.change}>
                        {l.change === "added" ? "+ " : l.change === "removed" ? "- " : "  "}
                        {l.text}
                        {"\n"}
                      </span>
                    ))}
                  </pre>
                  {checked.new_gates.length > 0 && (
                    <label className="designer__gates">
                      <input type="checkbox" checked={allowGates} onChange={(e) => setAllowGates(e.target.checked)} /> This adds shell commands that run as you: {checked.new_gates.join("; ")}
                    </label>
                  )}
                  {checked.check.errors.length > 0 && <p>Fix the errors before writing the file.</p>}
                  <button type="button" className="chip" disabled={checked.check.errors.length > 0 || (checked.new_gates.length > 0 && !allowGates)} onClick={() => void save()}>
                    Write file
                  </button>
                  <button type="button" className="chip" onClick={() => setReviewing(false)}>
                    Back to editing
                  </button>
                </section>
              ) : (
                <>
                  <StepInspector draft={open.draft} index={selected} agents={agents} onChange={change} />
                  <WorkflowInspector draft={open.draft} onChange={change} />
                </>
              )}
            </div>
          </div>
        </>
      )}
    </div>
  );
}
