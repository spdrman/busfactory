// The only way out of the webview: the host's `bridge` and `fixture_start` commands. The DTOs are
// the ones aibus-bridge generates from its Rust types, so the two sides cannot drift.
import { invoke } from "@tauri-apps/api/core";
import type { Invoke } from "../../../crates/aibus-bridge/ts/bridge";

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

export const startFixture = () => invoke<Replay>("fixture_start");
