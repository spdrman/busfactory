// @vitest-environment jsdom
import { renderHook, waitFor } from "@testing-library/react";
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useRunSource } from "./useRunSource";

const listed = [{ id: "kept" }];
vi.mock("../../data/ipc", () => ({
  inTauri: () => true,
  bridgeFor: () => async () => JSON.stringify({ status: "ok", reply: { kind: "runs", runs: listed } }),
  startFixture: async () => ({ run: "fixture-1", label: "fixture", capture: "c", cli_version: "v" }),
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

  it("falls back to the fixture when the saved run is gone", async () => {
    window.localStorage.setItem("aibus.desktop.v1.run", JSON.stringify("deleted"));
    const view = renderHook(() => useRunSource());
    await waitFor(() => expect(view.result.current.source).toBe("fixture"));
  });
});
