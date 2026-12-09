// A long list from the bridge, held only around what is on screen (#311).
import { useEffect, useReducer, useRef } from "react";

export const PAGE = 200;

interface Store<T> {
  key: string;
  count: number;
  error: string | null;
  busy: boolean;
  pages: Map<number, { stamp: number; items: T[] }>;
}

const empty = <T,>(key: string): Store<T> => ({ key, count: 0, error: null, busy: false, pages: new Map() });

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
  // After every render: whatever changed while a load was out is picked up when it lands.
  useEffect(() => {
    if (store.busy || key === "") return;
    const want = new Set<number>();
    for (let p = Math.floor(first / PAGE); p <= Math.floor(Math.max(first, last) / PAGE); p++) want.add(p);
    // The page the next event lands in, which is how an append-only list learns that it grew.
    if (appendOnly) want.add(Math.floor(store.count / PAGE));
    const need = [...want].filter((p) => {
      const held = store.pages.get(p);
      return !held || (held.stamp !== stamp && (!appendOnly || held.items.length < PAGE));
    });
    if (!need.length) return;
    store.busy = true;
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
      store.busy = false;
      if (ref.current === store) arrived();
    });
  });
  return {
    count: store.count,
    error: store.error,
    item: (i: number): T | undefined => store.pages.get(Math.floor(i / PAGE))?.items[i % PAGE],
  };
}
