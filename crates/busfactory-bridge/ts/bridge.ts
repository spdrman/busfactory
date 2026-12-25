// The hand-written half of the bridge (#306): typed calls and the subscription cursor. The DTOs
// come from ../bindings, generated from the Rust. `invoke` is injected so this module does not
// depend on Tauri; the desktop app passes its `bridge` command (#310).
import type { BridgeError } from "../bindings/BridgeError";
import type { ComparisonDto } from "../bindings/ComparisonDto";
import type { DiagnosticsDto } from "../bindings/DiagnosticsDto";
import type { EdgeDto } from "../bindings/EdgeDto";
import type { EventBatch } from "../bindings/EventBatch";
import type { GraphDelta } from "../bindings/GraphDelta";
import type { ProjectionDto } from "../bindings/ProjectionDto";
import type { MetricsDto } from "../bindings/MetricsDto";
import type { Reply } from "../bindings/Reply";
import type { ReplayDto } from "../bindings/ReplayDto";
import type { Request } from "../bindings/Request";
import type { Response } from "../bindings/Response";
import type { RowDto } from "../bindings/RowDto";
import type { RowFilter } from "../bindings/RowFilter";
import type { RunDto } from "../bindings/RunDto";
import type { SpanDto } from "../bindings/SpanDto";
import type { ToolCallDto } from "../bindings/ToolCallDto";
import type { TranscriptDto } from "../bindings/TranscriptDto";

export const BRIDGE_SCHEMA = 1;

export type Invoke = (requestJson: string) => Promise<string>;

export class BridgeFailure extends Error {
  constructor(readonly error: BridgeError) {
    super(`${error.code}: ${error.message}`);
  }
}

async function call(invoke: Invoke, command: Request["command"]): Promise<Reply> {
  const request: Request = { schema_version: BRIDGE_SCHEMA, command };
  const response: Response = JSON.parse(await invoke(JSON.stringify(request)));
  if (response.status === "error") throw new BridgeFailure(response.error);
  return response.reply;
}

export async function listRuns(invoke: Invoke): Promise<RunDto[]> {
  const reply = await call(invoke, { cmd: "list_runs" });
  if (reply.kind !== "runs") throw new Error(`unexpected reply ${reply.kind}`);
  return reply.runs;
}

export async function loadProjection(invoke: Invoke, run: string): Promise<ProjectionDto> {
  const reply = await call(invoke, { cmd: "projection", run });
  if (reply.kind !== "projection") throw new Error(`unexpected reply ${reply.kind}`);
  return reply.projection;
}

export async function loadGraph(invoke: Invoke, run: string, after: string | null): Promise<GraphDelta> {
  const reply = await call(invoke, { cmd: "graph", run, after, limit: null });
  if (reply.kind !== "graph") throw new Error(`unexpected reply ${reply.kind}`);
  return reply.delta;
}

export async function loadEdge(invoke: Invoke, run: string, attemptId: string, child: string): Promise<{ edge: EdgeDto; total: number }> {
  const reply = await call(invoke, { cmd: "edge", run, attempt_id: attemptId, child });
  if (reply.kind !== "edge") throw new Error(`unexpected reply ${reply.kind}`);
  return { edge: reply.edge, total: reply.total_sources };
}

export async function loadDriverTools(invoke: Invoke, run: string, attemptId: string, driverId: string, offset: number): Promise<{ tools: ToolCallDto[]; total: number }> {
  const reply = await call(invoke, { cmd: "driver_tools", run, attempt_id: attemptId, driver_id: driverId, offset, limit: null });
  if (reply.kind !== "driver_tools") throw new Error(`unexpected reply ${reply.kind}`);
  return { tools: reply.tools, total: reply.total };
}

export async function loadRows(invoke: Invoke, run: string, filter: RowFilter, offset: number | null, limit: number | null): Promise<{ total: number; matched: number; offset: number; rows: RowDto[] }> {
  const reply = await call(invoke, { cmd: "rows", run, filter, offset, limit });
  if (reply.kind !== "rows") throw new Error(`unexpected reply ${reply.kind}`);
  return reply;
}

export async function loadSpans(invoke: Invoke, run: string, collapsed: string[], offset: number, limit: number | null, reveal: string | null): Promise<{ total: number; run_ms: number; reveal: number | null; spans: SpanDto[] }> {
  const reply = await call(invoke, { cmd: "spans", run, collapsed, offset, limit, reveal });
  if (reply.kind !== "spans") throw new Error(`unexpected reply ${reply.kind}`);
  return reply;
}

export async function loadMetrics(invoke: Invoke, run: string, attemptId: string, driverId: string | null): Promise<MetricsDto> {
  const reply = await call(invoke, { cmd: "metrics", run, attempt_id: attemptId, driver_id: driverId });
  if (reply.kind !== "metrics") throw new Error(`unexpected reply ${reply.kind}`);
  return reply.metrics;
}

export async function loadTranscript(invoke: Invoke, run: string, eventId: string, offset: number): Promise<TranscriptDto> {
  const reply = await call(invoke, { cmd: "transcript", run, event_id: eventId, offset, limit: null });
  if (reply.kind !== "transcript") throw new Error(`unexpected reply ${reply.kind}`);
  return reply.transcript;
}

/** The recorded run after its first `at` events (`null`: all of them). Nothing is executed. */
export async function loadReplay(invoke: Invoke, run: string, at: number | null, speed: number): Promise<ReplayDto> {
  const reply = await call(invoke, { cmd: "replay", run, at, speed });
  if (reply.kind !== "replay") throw new Error(`unexpected reply ${reply.kind}`);
  return reply.replay;
}

export async function loadComparison(invoke: Invoke, a: string, b: string): Promise<ComparisonDto> {
  const reply = await call(invoke, { cmd: "compare", a, b });
  if (reply.kind !== "compare") throw new Error(`unexpected reply ${reply.kind}`);
  return reply.comparison;
}

/** Suggestions read from a recorded run. Nothing is applied. */
export async function loadDiagnostics(invoke: Invoke, run: string): Promise<DiagnosticsDto> {
  const reply = await call(invoke, { cmd: "diagnose", run });
  if (reply.kind !== "diagnostics") throw new Error(`unexpected reply ${reply.kind}`);
  return reply.diagnostics;
}

/** Mirrors `busfactory_bridge::Subscriber`: a batch applies only when it continues from the cursor. */
export class Subscriber {
  constructor(readonly run: string, public cursor: string | null = null) {}

  async fetch(invoke: Invoke, limit: number | null = null): Promise<EventBatch> {
    const reply = await call(invoke, { cmd: "events", run: this.run, after: this.cursor, limit });
    if (reply.kind !== "events") throw new Error(`unexpected reply ${reply.kind}`);
    return reply.batch;
  }

  /** Returns false on a gap (resubscribe by calling `fetch` again from the unchanged cursor). */
  apply(batch: EventBatch): boolean {
    const ids = batch.events.map((e) => e.event_id);
    const ascending = ids.every((id, i) => i === 0 || ids[i - 1] < id);
    const last = ids.length ? ids[ids.length - 1] : batch.after;
    const ok =
      batch.schema_version === BRIDGE_SCHEMA &&
      batch.run === this.run &&
      batch.after === this.cursor &&
      ascending &&
      batch.next === last &&
      (ids.length === 0 || this.cursor === null || ids[0] > this.cursor);
    if (ok) this.cursor = batch.next;
    return ok;
  }

  resync(projection: ProjectionDto): void {
    this.cursor = projection.head;
  }
}
