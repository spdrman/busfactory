// The designer's calls and its edits to a draft. The DTOs come from Rust (busfactory-bridge); reading,
// validating, diffing and writing the file are all Rust's (#309). Nothing here judges a route.
import { invoke } from "@tauri-apps/api/core";
import type { DesignerCommand } from "../../../../crates/busfactory-bridge/bindings/DesignerCommand";
import type { DesignerReply } from "../../../../crates/busfactory-bridge/bindings/DesignerReply";
import type { DesignerResponse } from "../../../../crates/busfactory-bridge/bindings/DesignerResponse";
import type { Draft } from "../../../../crates/busfactory-bridge/bindings/Draft";
import type { DraftStop } from "../../../../crates/busfactory-bridge/bindings/DraftStop";
import { BRIDGE_SCHEMA, type Invoke } from "../../../../crates/busfactory-bridge/ts/bridge";

export const tauriDesigner: Invoke = (request) => invoke<string>("designer", { request });

type Kind = DesignerReply["kind"];

export async function ask<K extends Kind>(via: Invoke, command: DesignerCommand, kind: K): Promise<Extract<DesignerReply, { kind: K }>> {
  const response: DesignerResponse = JSON.parse(await via(JSON.stringify({ schema_version: BRIDGE_SCHEMA, command })));
  if (response.status === "error") throw new Error(response.error.message);
  if (response.reply.kind !== kind) throw new Error(`unexpected reply ${response.reply.kind}`);
  return response.reply as Extract<DesignerReply, { kind: K }>;
}

export const newStop = (driver: string): DraftStop => ({
  origin: null,
  id: null,
  driver,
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

export const newDraft = (driver: string): Draft => ({
  description: "",
  revision: null,
  stops: [newStop(driver)],
  connections: [],
  limits: null,
  approvals: [],
});

/** The key connections and parents name a stop by: its id, else its driver when only one stop has it. */
export function keys(stops: DraftStop[]): string[] {
  const uses = new Map<string, number>();
  for (const s of stops) uses.set(s.driver, (uses.get(s.driver) ?? 0) + 1);
  return stops.map((s, i) => s.id || (uses.get(s.driver) === 1 ? s.driver : `${s.driver}#${i + 1}`));
}

/** The same draft with new stops, its connections and parents following each stop to its new key. */
function rekey(draft: Draft, stops: DraftStop[], was: (string | undefined)[]): Draft {
  const now = keys(stops);
  const to = new Map<string, string>();
  was.forEach((old, i) => old !== undefined && to.set(old, now[i]));
  const gone = new Set(keys(draft.stops).filter((k) => !to.has(k)));
  const follow = (k: string) => to.get(k) ?? k;
  return {
    ...draft,
    stops: stops.map((s) => (s.parent === null ? s : { ...s, parent: gone.has(s.parent) ? null : follow(s.parent) })),
    connections: draft.connections.filter((r) => !gone.has(r.from) && !gone.has(r.to)).map((r) => ({ ...r, from: follow(r.from), to: follow(r.to) })),
  };
}

export function setStop(draft: Draft, i: number, change: Partial<DraftStop>): Draft {
  return rekey(
    draft,
    draft.stops.map((s, j) => (i === j ? { ...s, ...change } : s)),
    keys(draft.stops),
  );
}

export function addStop(draft: Draft, driver: string): Draft {
  return rekey(draft, [...draft.stops, newStop(driver)], [...keys(draft.stops), undefined]);
}

export function removeStop(draft: Draft, i: number): Draft {
  const not = <T,>(list: T[]) => list.filter((_, j) => j !== i);
  return rekey(draft, not(draft.stops), not(keys(draft.stops)));
}

export function moveStop(draft: Draft, i: number, by: -1 | 1): Draft {
  const j = i + by;
  if (j < 0 || j >= draft.stops.length) return draft;
  const swap = <T,>(list: T[]) => list.map((v, k) => (k === i ? list[j] : k === j ? list[i] : v));
  return rekey(draft, swap(draft.stops), swap(keys(draft.stops)));
}

/** With no `[[connection]]` a route is the chain of its stops, native subagents aside. */
export function chain(draft: Draft): [string, string][] {
  const k = keys(draft.stops);
  const scheduled = k.filter((_, i) => draft.stops[i].mode !== "native");
  return scheduled.slice(1).map((to, i) => [scheduled[i], to]);
}

/** Adds a connection. The first one writes the chain out as connections too, so no transition is lost. */
export function connect(draft: Draft, from: string, to: string): Draft {
  const connection = (from: string, to: string, max: number | null = null) => ({ origin: null, from, to, when: "", max_iterations: max });
  const connections = draft.connections.length ? draft.connections : chain(draft).map(([a, b]) => connection(a, b));
  if (connections.some((r) => r.from === from && r.to === to)) return { ...draft, connections };
  const k = keys(draft.stops);
  // Back to an earlier stop (or itself) is a loop, which has to be bounded.
  return { ...draft, connections: [...connections, connection(from, to, k.indexOf(to) <= k.indexOf(from) ? 1 : null)] };
}
