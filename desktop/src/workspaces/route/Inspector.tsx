// The form half of the designer: everything the graph can do is here too, so the keyboard reaches
// all of it. It offers only what the route format has (#283, #288).
import type { DriverChoice } from "../../../../crates/busfactory-bridge/bindings/DriverChoice";
import type { Capability } from "../../../../crates/busfactory-bridge/bindings/Capability";
import type { Draft } from "../../../../crates/busfactory-bridge/bindings/Draft";
import type { RouteLimits } from "../../../../crates/busfactory-bridge/bindings/RouteLimits";
import { connect, keys, setStop } from "./designer";

const RUNTIMES = ["busfactory", "cli.claude", "cli.codex", "cli.gemini", "openrouter", "attached"];
const MODES = ["busfactory_managed", "native", "native_or_managed"];
const CAPABILITIES: Capability[] = ["repo_read", "repo_write", "shell", "network", "assign_driver", "network_write", "git_merge", "destructive_tool"];
const LIMITS: [keyof RouteLimits, string][] = [
  ["max_driver_shifts", "Most driver shifts"],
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

export function StopInspector({ draft, index, drivers, onChange }: { draft: Draft; index: number; drivers: DriverChoice[]; onChange: (next: Draft) => void }) {
  const stop = draft.stops[index];
  if (!stop) return null;
  const names = keys(draft.stops);
  const me = names[index];
  const set = (change: Parameters<typeof setStop>[2]) => onChange(setStop(draft, index, change));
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
  const known = drivers.some((a) => a.name === stop.driver);
  const connections = draft.connections.map((r, i) => ({ r, i })).filter(({ r }) => r.from === me);
  const setConnection = (i: number, change: Partial<Draft["connections"][number]>) => onChange({ ...draft, connections: draft.connections.map((r, j) => (i === j ? { ...r, ...change } : r)) });
  return (
    <form className="designer__form" aria-label={`Stop ${me}`} onSubmit={(e) => e.preventDefault()}>
      {select("Driver", stop.driver, [...(known ? [] : [stop.driver]), ...drivers.map((a) => a.name)], (driver) => set({ driver }))}
      <label>
        Stop id
        <input value={stop.id ?? ""} placeholder={me} onChange={(e) => set({ id: optional(e.target.value) })} />
      </label>
      <label>
        Model
        <input value={stop.model ?? ""} placeholder={`driver's model (${drivers.find((a) => a.name === stop.driver)?.model ?? "unknown"})`} onChange={(e) => set({ model: optional(e.target.value) })} />
      </label>
      <label>
        Prompt
        <textarea rows={6} value={stop.prompt} onChange={(e) => set({ prompt: e.target.value })} />
      </label>
      {select("Runtime", stop.runtime, RUNTIMES, (v) => set({ runtime: v as typeof stop.runtime }))}
      {select("Mode", stop.mode, MODES, (v) => set({ mode: v as typeof stop.mode }))}
      {select("Launched by", stop.parent ?? "", ["", ...names.filter((n) => n !== me)], (v) => set({ parent: optional(v) }))}
      {select("Isolation", stop.isolation, ["none", "git_worktree"], (v) => set({ isolation: v as typeof stop.isolation }))}
      {select("Hands on", stop.output, ["summary", "json", "none"], (v) => set({ output: v as typeof stop.output }))}
      <label>
        Gate (shell command that runs as you)
        <input readOnly value={stop.gate ?? ""} placeholder="none" aria-describedby="designer-gate-hint" />
      </label>
      <p id="designer-gate-hint" className="muted">
        Read only here. Write a gate into the file by hand, or run busfactory route install &lt;file&gt; --allow gates.
      </p>
      <label>
        Retries on failure
        <input type="number" min={0} max={5} value={stop.retries} onChange={(e) => set({ retries: count(e.target.value) ?? 0 })} />
      </label>
      <Choices legend="Requires" chosen={stop.requires} onChange={(requires) => set({ requires })} />
      <fieldset>
        <legend>Connections from this stop</legend>
        {draft.connections.length === 0 && <p className="muted">No connections: the stops run as a chain, in order.</p>}
        {connections.map(({ r, i }) => (
          <div key={i} className="designer__connection">
            <span>to {r.to}</span>
            <label>
              When
              <input aria-label={`When, connection to ${r.to}`} value={r.when} placeholder={`${me}.completed`} onChange={(e) => setConnection(i, { when: e.target.value })} />
            </label>
            <label>
              Loop limit
              <input type="number" min={1} max={10} aria-label={`Loop limit, connection to ${r.to}`} value={r.max_iterations ?? ""} onChange={(e) => setConnection(i, { max_iterations: count(e.target.value) })} />
            </label>
            <button type="button" className="chip" aria-label={`Remove connection to ${r.to}`} onClick={() => onChange({ ...draft, connections: draft.connections.filter((_, j) => j !== i) })}>
              Remove
            </button>
          </div>
        ))}
        <label>
          Add a connection to
          <select value="" onChange={(e) => e.target.value && onChange(connect(draft, me, e.target.value))}>
            <option value="">choose a stop</option>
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

export function RouteInspector({ draft, onChange }: { draft: Draft; onChange: (next: Draft) => void }) {
  const limit = (key: keyof RouteLimits, value: number | null) => {
    const next: RouteLimits = { max_driver_shifts: null, max_parallel: null, max_wall_seconds: null, ...draft.limits, [key]: value };
    onChange({ ...draft, limits: Object.values(next).every((v) => v === null) ? null : next });
  };
  return (
    <form className="designer__form" aria-label="Route settings" onSubmit={(e) => e.preventDefault()}>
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
