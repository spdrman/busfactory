// A long list from the bridge, held only around what is on screen (#311).
import { useEffect, useReducer, useRef } from "react";

export const PAGE = 200;
/** The most pages held, so scrolling a long run end to end does not keep all of it (#316). */
export const MAX_PAGES = 8;

interface Store<T> {
  key: string;
  count: number;
  error: string | null;
  pages: Map<number, { stamp: number; items: T[] }>;
}

const empty = <T,>(key: string): Store<T> => ({ key, count: 0, error: null, pages: new Map() });

/**
 * The items `first..last` of the list named by `key`, loaded a page at a time. `stamp` grows when
 * the run does. An append-only list never reloads a full page; any other reloads what is on screen.
 */
export function useWindow<T>(
  key: string,
  stamp: number,
  [first, last]: [number, number],
  appendOnly: boolean,
  load: (offset: number, limit: number) => Promise<{ count: number; items: T[] }>,
) {
  const [, arrived] = useReducer((n: number) => n + 1, 0);
  const ref = useRef<Store<T>>(empty(key));
  if (ref.current.key !== key) ref.current = empty(key);
  const store = ref.current;
  // One load out at a time, whatever the list is called by then: typing in a search box or a fast
  // run must not queue requests faster than the host answers them.
  const busy = useRef(false);
  // After every render: whatever changed while a load was out is picked up when it lands.
  useEffect(() => {
    if (busy.current || key === "") return;
    const want = new Set<number>();
    for (let p = Math.floor(first / PAGE); p <= Math.floor(Math.max(first, last) / PAGE); p++) want.add(p);
    // The page the next event lands in, which is how an append-only list learns that it grew.
    if (appendOnly) want.add(Math.floor(store.count / PAGE));
    const need = [...want].filter((p) => {
      const held = store.pages.get(p);
      return !held || (held.stamp !== stamp && (!appendOnly || held.items.length < PAGE));
    });
    if (!need.length) return;
    busy.current = true;
    void Promise.all(
      need.map((p) =>
        load(p * PAGE, PAGE).then(
          (r) => {
            store.pages.set(p, { stamp, items: r.items });
            store.count = r.count;
            store.error = null;
          },
          (e) => {
            store.pages.set(p, { stamp, items: [] });
            store.error = String(e instanceof Error ? e.message : e);
          },
        ),
      ),
    ).then(() => {
      busy.current = false;
      // Pages furthest from what is on screen go first. The last one asked for is the newest tail.
      const middle = (first + last) / 2 / PAGE;
      const far = [...store.pages.keys()].sort((a, b) => Math.abs(b - middle) - Math.abs(a - middle));
      for (const p of far) {
        if (store.pages.size <= MAX_PAGES) break;
        if (!want.has(p)) store.pages.delete(p);
      }
      arrived();
    });
  });
  return {
    count: store.count,
    error: store.error,
    item: (i: number): T | undefined => store.pages.get(Math.floor(i / PAGE))?.items[i % PAGE],
  };
}
