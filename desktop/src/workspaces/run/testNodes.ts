import type { GraphNodeDto } from "../../../../crates/busfactory-bridge/bindings/GraphNodeDto";

/** A graph node as the bridge sends it, for tests. */
export function driver(id: string, parent: string | null, over: Partial<GraphNodeDto> = {}): GraphNodeDto {
  return {
    attempt_id: "att",
    driver_id: id,
    provider: "claude-code",
    role: parent === null ? "lead" : `driver-${id}`,
    status: null,
    started_at: "2026-12-08T00:00:00.000Z",
    ended_at: null,
    parent,
    via_tool_use_id: parent === null ? null : `tu-${id}`,
    level: parent === null ? null : "observed",
    cross_checked: false,
    sources: parent === null ? 0 : 2,
    tools: 0,
    tools_failed: 0,
    tools_open: 0,
    ...over,
  };
}
