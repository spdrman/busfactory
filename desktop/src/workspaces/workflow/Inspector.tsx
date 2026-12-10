// The form half of the designer: everything the graph can do is here too, so the keyboard reaches
// all of it. It offers only what the workflow format has (#283, #288).
import type { AgentChoice } from "../../../../crates/busfactory-bridge/bindings/AgentChoice";
import type { Capability } from "../../../../crates/busfactory-bridge/bindings/Capability";
import type { Draft } from "../../../../crates/busfactory-bridge/bindings/Draft";
import type { WorkflowLimits } from "../../../../crates/busfactory-bridge/bindings/WorkflowLimits";
import { connect, keys, setStep } from "./designer";

const RUNTIMES = ["busfactory", "cli.claude", "cli.codex", "cli.gemini", "openrouter", "attached"];
const MODES = ["busfactory_managed", "native", "native_or_managed"];
const CAPABILITIES: Capability[] = ["repo_read", "repo_write", "shell", "network", "delegate", "network_write", "git_merge", "destructive_tool"];
const LIMITS: [keyof WorkflowLimits, string][] = [
  ["max_agent_runs", "Most agent runs"],
  ["max_parallel", "Most in parallel"],
  ["max_wall_seconds", "Most seconds"],
];

const optional = (v: string) => (v === "" ? null : v);
const count = (v: string) => (v === "" ? null : Math.max(0, Math.trunc(Number(v))));

function Choices({ legend, chosen, onChange }: { legend: string; chosen: Capability[]; onChange: (next: Capability[]) => void }) {
  return (
    <fieldset className="designer__choices">
      <legend>{legend}</legend>
      {CAPABILITIES.map((c) => (
        <label key={c}>
          <input type="checkbox" checked={chosen.includes(c)} onChange={(e) => onChange(e.target.checked ? [...chosen, c] : chosen.filter((x) => x !== c))} /> {c}
        </label>
      ))}
    </fieldset>
  );
}

export function StepInspector({ draft, index, agents, onChange }: { draft: Draft; index: number; agents: AgentChoice[]; onChange: (next: Draft) => void }) {
  const step = draft.steps[index];
  if (!step) return null;
  const names = keys(draft.steps);
  const me = names[index];
  const set = (change: Parameters<typeof setStep>[2]) => onChange(setStep(draft, index, change));
  const select = (label: string, value: string, options: string[], pick: (v: string) => void) => (
    <label>
      {label}
      <select value={value} onChange={(e) => pick(e.target.value)}>
        {options.map((o) => (
          <option key={o} value={o}>
            {o === "" ? "none" : o}
          </option>
        ))}
      </select>
    </label>
  );
  const known = agents.some((a) => a.name === step.agent);
  const routes = draft.routes.map((r, i) => ({ r, i })).filter(({ r }) => r.from === me);
  const setRoute = (i: number, change: Partial<Draft["routes"][number]>) => onChange({ ...draft, routes: draft.routes.map((r, j) => (i === j ? { ...r, ...change } : r)) });
  return (
    <form className="designer__form" aria-label={`Step ${me}`} onSubmit={(e) => e.preventDefault()}>
      {select("Agent", step.agent, [...(known ? [] : [step.agent]), ...agents.map((a) => a.name)], (agent) => set({ agent }))}
      <label>
        Step id
        <input value={step.id ?? ""} placeholder={me} onChange={(e) => set({ id: optional(e.target.value) })} />
      </label>
      <label>
        Model
        <input value={step.model ?? ""} placeholder={`agent's model (${agents.find((a) => a.name === step.agent)?.model ?? "unknown"})`} onChange={(e) => set({ model: optional(e.target.value) })} />
      </label>
      <label>
        Prompt
        <textarea rows={6} value={step.prompt} onChange={(e) => set({ prompt: e.target.value })} />
      </label>
      {select("Runtime", step.runtime, RUNTIMES, (v) => set({ runtime: v as typeof step.runtime }))}
      {select("Mode", step.mode, MODES, (v) => set({ mode: v as typeof step.mode }))}
      {select("Launched by", step.parent ?? "", ["", ...names.filter((n) => n !== me)], (v) => set({ parent: optional(v) }))}
      {select("Isolation", step.isolation, ["none", "git_worktree"], (v) => set({ isolation: v as typeof step.isolation }))}
      {select("Hands on", step.output, ["summary", "json", "none"], (v) => set({ output: v as typeof step.output }))}
      <label>
        Gate (shell command that runs as you)
        <input readOnly value={step.gate ?? ""} placeholder="none" aria-describedby="designer-gate-hint" />
      </label>
      <p id="designer-gate-hint" className="muted">
        Read only here. Write a gate into the file by hand, or run busfactory workflow install &lt;file&gt; --allow gates.
      </p>
      <label>
        Retries on failure
        <input type="number" min={0} max={5} value={step.retries} onChange={(e) => set({ retries: count(e.target.value) ?? 0 })} />
      </label>
      <Choices legend="Requires" chosen={step.requires} onChange={(requires) => set({ requires })} />
      <fieldset>
        <legend>Routes from this step</legend>
        {draft.routes.length === 0 && <p className="muted">No routes: the steps run as a chain, in order.</p>}
        {routes.map(({ r, i }) => (
          <div key={i} className="designer__route">
            <span>to {r.to}</span>
            <label>
              When
              <input aria-label={`When, route to ${r.to}`} value={r.when} placeholder={`${me}.completed`} onChange={(e) => setRoute(i, { when: e.target.value })} />
            </label>
            <label>
              Loop limit
              <input type="number" min={1} max={10} aria-label={`Loop limit, route to ${r.to}`} value={r.max_iterations ?? ""} onChange={(e) => setRoute(i, { max_iterations: count(e.target.value) })} />
            </label>
            <button type="button" className="chip" aria-label={`Remove route to ${r.to}`} onClick={() => onChange({ ...draft, routes: draft.routes.filter((_, j) => j !== i) })}>
              Remove
            </button>
          </div>
        ))}
        <label>
          Add a route to
          <select value="" onChange={(e) => e.target.value && onChange(connect(draft, me, e.target.value))}>
            <option value="">choose a step</option>
            {names.map((n) => (
              <option key={n} value={n}>
                {n}
              </option>
            ))}
          </select>
        </label>
      </fieldset>
    </form>
  );
}

export function WorkflowInspector({ draft, onChange }: { draft: Draft; onChange: (next: Draft) => void }) {
  const limit = (key: keyof WorkflowLimits, value: number | null) => {
    const next: WorkflowLimits = { max_agent_runs: null, max_parallel: null, max_wall_seconds: null, ...draft.limits, [key]: value };
    onChange({ ...draft, limits: Object.values(next).every((v) => v === null) ? null : next });
  };
  return (
    <form className="designer__form" aria-label="Workflow settings" onSubmit={(e) => e.preventDefault()}>
      <label>
        Description
        <input value={draft.description} onChange={(e) => onChange({ ...draft, description: e.target.value })} />
      </label>
      {LIMITS.map(([key, label]) => (
        <label key={key}>
          {label}
          <input type="number" min={1} value={draft.limits?.[key] ?? ""} onChange={(e) => limit(key, count(e.target.value))} />
        </label>
      ))}
      <Choices legend="Hold for a person's yes" chosen={draft.approvals} onChange={(approvals) => onChange({ ...draft, approvals })} />
    </form>
  );
}
