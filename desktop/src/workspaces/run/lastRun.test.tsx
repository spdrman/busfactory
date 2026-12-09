// @vitest-environment jsdom
import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useRunSource } from "./useRunSource";

const listed = [{ id: "kept" }];
// Set by a test that needs the start-up replay to still be on its way when something else happens.
let held: Promise<void> | null = null;
vi.mock("../../data/ipc", () => ({
  inTauri: () => true,
  bridgeFor: () => async () => JSON.stringify({ status: "ok", reply: { kind: "runs", runs: listed } }),
  startFixture: async () => {
    await held;
    return { run: "fixture-1", label: "fixture", capture: "c", cli_version: "v" };
  },
}));

describe("reopening the last run (#313)", () => {
  beforeEach(() => window.localStorage.clear());

  it("opens the run that was open, and forgets it when the fixture is asked for", async () => {
    const first = renderHook(() => useRunSource());
    await waitFor(() => expect(first.result.current.source).toBe("fixture"));
    act(() => first.result.current.open("kept"));
    first.unmount();
    const second = renderHook(() => useRunSource());
    await waitFor(() => expect(second.result.current.run).toBe("kept"));
    expect(second.result.current.source).toBe("runs");
    await act(() => second.result.current.replayFixture());
    second.unmount();
    const third = renderHook(() => useRunSource());
    await waitFor(() => expect(third.result.current.source).toBe("fixture"));
  });

  it("keeps a run picked while the start-up replay is still on its way (#318)", async () => {
    let release = () => {};
    held = new Promise<void>((done) => (release = done));
    const view = renderHook(() => useRunSource());
    act(() => view.result.current.open("kept"));
    await act(async () => release());
    held = null;
    await waitFor(() => expect(view.result.current.replay).not.toBeNull());
    expect(view.result.current.source).toBe("runs");
    expect(view.result.current.run).toBe("kept");
    expect(window.localStorage.getItem("busfactory.desktop.v1.run")).toBe(JSON.stringify("kept"));
    // Asked for by hand, the fixture still takes over.
    await act(() => view.result.current.replayFixture());
    expect(view.result.current.source).toBe("fixture");
    expect(window.localStorage.getItem("busfactory.desktop.v1.run")).toBe("null");
  });

  it("falls back to the fixture when the saved run is gone", async () => {
    window.localStorage.setItem("busfactory.desktop.v1.run", JSON.stringify("deleted"));
    const view = renderHook(() => useRunSource());
    await waitFor(() => expect(view.result.current.source).toBe("fixture"));
  });
});
