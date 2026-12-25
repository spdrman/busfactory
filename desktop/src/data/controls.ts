// The provider and runtime commands of the host (#312). The webview sends ids, the task text and
// an answer; the host builds every argument and checks it again.
import { invoke } from "@tauri-apps/api/core";
import type { ControlsDto } from "../../../crates/busfactory-bridge/bindings/ControlsDto";
import type { ProbeDto } from "../../../crates/busfactory-bridge/bindings/ProbeDto";
import type { ProvidersDto } from "../../../crates/busfactory-bridge/bindings/ProvidersDto";

export type Answer =
  | { kind: "approve"; stop: string; holds: string[] }
  | { kind: "reconcile"; stop: string; applied: boolean };

export const controlsApi = {
  providers: () => invoke<ProvidersDto>("provider_overview"),
  probe: (id: string) => invoke<ProbeDto>("provider_probe", { id }),
  runs: () => invoke<ControlsDto>("run_overview"),
  start: (route: string, task: string) => invoke<void>("route_start", { route, task }),
  resume: (journey: string, answer: Answer | null) => invoke<void>("journey_resume", { journey, answer }),
  cancel: (journey: string) => invoke<void>("journey_cancel", { journey }),
};

export type ControlsApi = typeof controlsApi;
