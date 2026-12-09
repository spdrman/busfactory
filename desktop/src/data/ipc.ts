// The only way out of the webview: the host's `artifact_open`, `bridge` and
// `fixture_start` commands. The DTOs are
// the ones busfactory-bridge generates from its Rust types, so the two sides cannot drift.
import { invoke } from "@tauri-apps/api/core";
import type { Invoke } from "../../../crates/busfactory-bridge/ts/bridge";

export type Source = "runs" | "fixture";

export interface Replay {
  run: string;
  label: string;
  capture: string;
  cli_version: string;
}

export const inTauri = () => typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export const bridgeFor =
  (source: Source): Invoke =>
  (request) =>
    invoke<string>("bridge", { source, request });

export type ArtifactAction = "reveal" | "open";

/** `confirmed` is the user's yes to opening the file with the system's app; revealing needs none. */
export const openArtifact = (source: Source, run: string, eventId: string, action: ArtifactAction) =>
  invoke<void>("artifact_open", { source, run, eventId, action, confirmed: action === "open" });

export const startFixture = () => invoke<Replay>("fixture_start");
