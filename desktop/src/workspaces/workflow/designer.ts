// The designer's calls and its edits to a draft. The DTOs come from Rust (busfactory-bridge); reading,
// validating, diffing and writing the file are all Rust's (#309). Nothing here judges a workflow.
import { invoke } from "@tauri-apps/api/core";
import type { DesignerCommand } from "../../../../crates/busfactory-bridge/bindings/DesignerCommand";
import type { DesignerReply } from "../../../../crates/busfactory-bridge/bindings/DesignerReply";
import type { DesignerResponse } from "../../../../crates/busfactory-bridge/bindings/DesignerResponse";
import type { Draft } from "../../../../crates/busfactory-bridge/bindings/Draft";
import type { DraftStep } from "../../../../crates/busfactory-bridge/bindings/DraftStep";
import { BRIDGE_SCHEMA, type Invoke } from "../../../../crates/busfactory-bridge/ts/bridge";

export const tauriDesigner: Invoke = (request) => invoke<string>("designer", { request });

type Kind = DesignerReply["kind"];

export async function ask<K extends Kind>(via: Invoke, command: DesignerCommand, kind: K): Promise<Extract<DesignerReply, { kind: K }>> {
  const response: DesignerResponse = JSON.parse(await via(JSON.stringify({ schema_version: BRIDGE_SCHEMA, command })));
  if (response.status === "error") throw new Error(response.error.message);
  if (response.reply.kind !== kind) throw new Error(`unexpected reply ${response.reply.kind}`);
  return response.reply as Extract<DesignerReply, { kind: K }>;
}

export const newStep = (agent: string): DraftStep => ({
  origin: null,
  id: null,
  agent,
  prompt: "{{input}}",
  model: null,
  gate: null,
  retries: 0,
  runtime: "busfactory",
  mode: "busfactory_managed",
  parent: null,
  requires: [],
  isolation: "none",
  attach_to: null,
  output: "summary",
  position: null,
});

export const newDraft = (agent: string): Draft => ({
  description: "",
  revision: null,
  steps: [newStep(agent)],
  routes: [],
  limits: null,
  approvals: [],
});

/** The key routes and parents name a step by: its id, else its agent when only one step has it. */
export function keys(steps: DraftStep[]): string[] {
  const uses = new Map<string, number>();
  for (const s of steps) uses.set(s.agent, (uses.get(s.agent) ?? 0) + 1);
  return steps.map((s, i) => s.id || (uses.get(s.agent) === 1 ? s.agent : `${s.agent}#${i + 1}`));
}

/** The same draft with new steps, its routes and parents following each step to its new key. */
function rekey(draft: Draft, steps: DraftStep[], was: (string | undefined)[]): Draft {
  const now = keys(steps);
  const to = new Map<string, string>();
  was.forEach((old, i) => old !== undefined && to.set(old, now[i]));
  const gone = new Set(keys(draft.steps).filter((k) => !to.has(k)));
  const follow = (k: string) => to.get(k) ?? k;
  return {
    ...draft,
    steps: steps.map((s) => (s.parent === null ? s : { ...s, parent: gone.has(s.parent) ? null : follow(s.parent) })),
    routes: draft.routes.filter((r) => !gone.has(r.from) && !gone.has(r.to)).map((r) => ({ ...r, from: follow(r.from), to: follow(r.to) })),
  };
}

export function setStep(draft: Draft, i: number, change: Partial<DraftStep>): Draft {
  return rekey(
    draft,
    draft.steps.map((s, j) => (i === j ? { ...s, ...change } : s)),
    keys(draft.steps),
  );
}

export function addStep(draft: Draft, agent: string): Draft {
  return rekey(draft, [...draft.steps, newStep(agent)], [...keys(draft.steps), undefined]);
}

export function removeStep(draft: Draft, i: number): Draft {
  const not = <T,>(list: T[]) => list.filter((_, j) => j !== i);
  return rekey(draft, not(draft.steps), not(keys(draft.steps)));
}

export function moveStep(draft: Draft, i: number, by: -1 | 1): Draft {
  const j = i + by;
  if (j < 0 || j >= draft.steps.length) return draft;
  const swap = <T,>(list: T[]) => list.map((v, k) => (k === i ? list[j] : k === j ? list[i] : v));
  return rekey(draft, swap(draft.steps), swap(keys(draft.steps)));
}

/** With no `[[route]]` a workflow is the chain of its steps, native subagents aside. */
export function chain(draft: Draft): [string, string][] {
  const k = keys(draft.steps);
  const scheduled = k.filter((_, i) => draft.steps[i].mode !== "native");
  return scheduled.slice(1).map((to, i) => [scheduled[i], to]);
}

/** Adds a route. The first one writes the chain out as routes too, so no transition is lost. */
export function connect(draft: Draft, from: string, to: string): Draft {
  const route = (from: string, to: string, max: number | null = null) => ({ origin: null, from, to, when: "", max_iterations: max });
  const routes = draft.routes.length ? draft.routes : chain(draft).map(([a, b]) => route(a, b));
  if (routes.some((r) => r.from === from && r.to === to)) return { ...draft, routes };
  const k = keys(draft.steps);
  // Back to an earlier step (or itself) is a loop, which has to be bounded.
  return { ...draft, routes: [...routes, route(from, to, k.indexOf(to) <= k.indexOf(from) ? 1 : null)] };
}
