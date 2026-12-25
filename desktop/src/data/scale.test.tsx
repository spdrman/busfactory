// @vitest-environment jsdom
// #316: what the window holds and asks for stays bounded however long the run is and however fast
// it grows. Counts only.
import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { visibleGraph, FULL_VIEW, MAX_VISIBLE } from "../workspaces/run/graph/model";
import { layout } from "../workspaces/run/graph/layout";
import { driver } from "../workspaces/run/testNodes";
import { keyOf } from "./graph";
import { useLatest } from "./useLatest";
import { MAX_PAGES, PAGE, useWindow } from "./useWindow";

const TOTAL = 100_000;
const items = (offset: number, limit: number) => ({ count: TOTAL, items: Array.from({ length: limit }, (_, i) => offset + i) });

/** Promises that land only when the test says so. */
function held<T>() {
  const waiting: ((v: T) => void)[] = [];
  return {
    ask: () => new Promise<T>((r) => waiting.push(r)),
    land: (v: T) => act(async () => waiting.shift()!(v)),
    out: () => waiting.length,
  };
}

describe("a long run in the window", () => {
  it("keeps only the pages around what is on screen", async () => {
    let asked = 0;
    const load = async (offset: number, limit: number) => (asked++, items(offset, limit));
    const { result, rerender } = renderHook(({ first }) => useWindow<number>("run", 1, [first, first + 20], false, load), { initialProps: { first: 0 } });
    // Scrolled from the top to far down, a page at a time.
    for (let p = 0; p < 50; p++) {
      rerender({ first: p * PAGE });
      await waitFor(() => expect(result.current.item(p * PAGE)).toBe(p * PAGE));
    }
    const kept = Array.from({ length: 50 }, (_, p) => result.current.item(p * PAGE)).filter((v) => v !== undefined);
    expect(kept.length).toBeLessThanOrEqual(MAX_PAGES);
    expect(kept).toContain(49 * PAGE);
    expect(result.current.item(0)).toBeUndefined();
    const before = asked;
    rerender({ first: 0 });
    await waitFor(() => expect(result.current.item(0)).toBe(0));
    expect(asked).toBe(before + 1);
  });

  it("never has more than one window request out, however fast the question changes", async () => {
    const calls: string[] = [];
    const requests = held<{ count: number; items: number[] }>();
    const { rerender } = renderHook(
      ({ search, stamp }) =>
        useWindow<number>(search, stamp, [0, 20], false, () => {
          calls.push(search);
          return requests.ask();
        }),
      { initialProps: { search: "a", stamp: 1 } },
    );
    for (const [i, search] of ["ag", "age", "agen", "agent"].entries()) rerender({ search, stamp: i + 2 });
    expect(requests.out()).toBe(1);
    await requests.land({ count: 1, items: [1] });
    await waitFor(() => expect(requests.out()).toBe(1));
    expect(calls).toEqual(["a", "agent"]);
  });

  it("asks about a changing node once at a time, and then about the newest", async () => {
    const calls: number[] = [];
    const requests = held<number>();
    const { result, rerender } = renderHook(
      ({ stamp }) =>
        useLatest("node", stamp, () => {
          calls.push(stamp);
          return requests.ask();
        }),
      { initialProps: { stamp: 1 } },
    );
    for (let stamp = 2; stamp <= 500; stamp++) rerender({ stamp });
    expect(requests.out()).toBe(1);
    await requests.land(10);
    expect(result.current).toEqual({ value: 10 });
    expect(requests.out()).toBe(1);
    await requests.land(20);
    expect(result.current).toEqual({ value: 20 });
    expect(calls).toEqual([1, 500]);
    expect(requests.out()).toBe(0);
  });

  it("draws a bounded graph of a run with thousands of drivers", () => {
    const nodes = new Map(
      Array.from({ length: 2_000 }, (_, i) => driver(`a${i}`, i === 0 ? null : `a${Math.floor((i - 1) / 4)}`)).map((n) => [keyOf(n.attempt_id, n.driver_id), n]),
    );
    const visible = visibleGraph(nodes, FULL_VIEW);
    expect(visible.shown.length).toBe(MAX_VISIBLE);
    expect(visible.hidden).toBe(2_000 - MAX_VISIBLE);
    expect(layout(visible.shown).size).toBe(MAX_VISIBLE);
  });
});
