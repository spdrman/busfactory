// One question at a time about something that keeps changing (#316).
import { useEffect, useReducer, useRef, useState } from "react";

export type Answer<T> = { value: T } | { error: string };

/**
 * The answer of `load` for `id`, asked again when `stamp` changes. While a request is out nothing
 * else is sent; when it lands, only the newest question is asked. `null` until `id` has an answer,
 * and with no `id` nothing is asked.
 */
export function useLatest<T>(id: string | null, stamp: unknown, load: () => Promise<T>): Answer<T> | null {
  const [found, setFound] = useState<{ id: string; answer: Answer<T> } | null>(null);
  const [landed, land] = useReducer((n: number) => n + 1, 0);
  const busy = useRef(false);
  const asked = useRef<{ id: string; stamp: unknown } | null>(null);
  useEffect(() => {
    if (id === null || busy.current || (asked.current?.id === id && asked.current.stamp === stamp)) return;
    busy.current = true;
    asked.current = { id, stamp };
    const done = (answer: Answer<T>) => {
      busy.current = false;
      setFound({ id, answer });
      land();
    };
    load().then(
      (value) => done({ value }),
      (e) => done({ error: String(e) }),
    );
  }, [id, stamp, load, landed]);
  return found && found.id === id ? found.answer : null;
}
