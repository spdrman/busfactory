// Which part of the graph is on screen. A run can hold hundreds of drivers; the canvas holds at most
// `MAX_VISIBLE` of them, chosen by collapse, focus, search and filters.
import type { GraphNodeDto } from "../../../../../crates/busfactory-bridge/bindings/GraphNodeDto";
import type { Visibility } from "../../../../../crates/busfactory-bridge/bindings/Visibility";
import { keyOf } from "../../../data/graph";

export const MAX_VISIBLE = 200;

export type StatusFilter = "all" | "running" | "failed";

export interface View {
  collapsed: ReadonlySet<string>;
  /** Show only this node and what it delegated. */
  focus: string | null;
  search: string;
  level: Visibility | "all";
  status: StatusFilter;
}

export const FULL_VIEW: View = { collapsed: new Set(), focus: null, search: "", level: "all", status: "all" };

export interface Shown {
  key: string;
  node: GraphNodeDto;
  /** The parent's key when the parent is on screen. */
  parent: string | null;
  depth: number;
  children: number;
  collapsed: boolean;
  /** False for an ancestor that is only there to place a search or filter match. */
  match: boolean;
}

export interface Visible {
  shown: Shown[];
  /** Matching drivers left out by the cap or by a collapsed parent. */
  hidden: number;
}

export const statusOf = (n: GraphNodeDto) => n.status ?? (n.ended_at ? "stopped" : "running");

function matches(n: GraphNodeDto, view: View, q: string) {
  if (view.level !== "all" && n.level !== view.level) return false;
  if (view.status === "running" && (n.status !== null || n.ended_at !== null)) return false;
  if (view.status === "failed" && !(n.status === "failed" || n.tools_failed > 0)) return false;
  if (!q) return true;
  return [n.driver_id, n.role, n.status, n.via_tool_use_id, n.provider, n.attempt_id].some((v) => v?.toLowerCase().includes(q));
}

export function visibleGraph(nodes: ReadonlyMap<string, GraphNodeDto>, view: View, cap = MAX_VISIBLE): Visible {
  const parentOf = new Map<string, string>();
  const children = new Map<string, string[]>();
  const roots: string[] = [];
  for (const [key, n] of nodes) {
    const p = n.parent === null ? null : keyOf(n.attempt_id, n.parent);
    if (p !== null && p !== key && nodes.has(p)) {
      parentOf.set(key, p);
      const list = children.get(p);
      if (list) list.push(key);
      else children.set(p, [key]);
    } else roots.push(key);
  }
  const q = view.search.trim().toLowerCase();
  const filtering = q !== "" || view.level !== "all" || view.status !== "all";
  const start = view.focus !== null && nodes.has(view.focus) ? [view.focus] : roots;

  // Breadth first from the roots, so what is cut by the cap is the deepest and the latest.
  const order: { key: string; depth: number; open: boolean }[] = [];
  const seen = new Set<string>();
  for (const key of start) {
    seen.add(key);
    order.push({ key, depth: 0, open: true });
  }
  for (let i = 0; i < order.length; i++) {
    const { key, depth, open } = order[i];
    // A search or a filter looks inside collapsed subtrees; the plain view does not.
    const below = open && (filtering || !view.collapsed.has(key));
    for (const c of children.get(key) ?? []) {
      if (seen.has(c)) continue;
      seen.add(c);
      order.push({ key: c, depth: depth + 1, open: below });
    }
  }

  const candidates = order.filter((o) => o.open && (!filtering || matches(nodes.get(o.key)!, view, q)));
  const picked = new Set<string>();
  const matched = new Set<string>();
  const inScope = new Set(order.map((o) => o.key));
  for (const { key } of candidates) {
    const path: string[] = [];
    for (let k: string | undefined = key; k !== undefined && inScope.has(k) && !picked.has(k) && !path.includes(k); k = parentOf.get(k)) path.push(k);
    if (picked.size + path.length > cap) continue;
    for (const k of path) picked.add(k);
    matched.add(key);
  }
  const shown = order
    .filter((o) => picked.has(o.key))
    .map(({ key, depth }): Shown => {
      const parent = parentOf.get(key);
      return {
        key,
        node: nodes.get(key)!,
        parent: parent !== undefined && picked.has(parent) ? parent : null,
        depth,
        children: children.get(key)?.length ?? 0,
        collapsed: !filtering && view.collapsed.has(key),
        match: !filtering || matched.has(key),
      };
    });
  const matching = filtering ? order.filter((o) => matches(nodes.get(o.key)!, view, q)).length : order.length;
  return { shown, hidden: matching - matched.size };
}
