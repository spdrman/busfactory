// What is being followed: the fixture replay (the start-up default) or a recorded run.
import { useCallback, useEffect, useMemo, useState } from "react";
import type { RunDto } from "../../../../crates/aibus-bridge/bindings/RunDto";
import { listRuns } from "../../../../crates/aibus-bridge/ts/bridge";
import { bridgeFor, inTauri, startFixture, type Replay, type Source } from "../../data/ipc";

export function useRunSource() {
  const [target, setTarget] = useState<{ source: Source; run: string } | null>(null);
  const [replay, setReplay] = useState<Replay | null>(null);
  const [runs, setRuns] = useState<RunDto[]>([]);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    if (inTauri()) await listRuns(bridgeFor("runs")).then(setRuns, (e) => setError(String(e)));
  }, []);
  const replayFixture = useCallback(async () => {
    if (!inTauri()) {
      setError("This page is not running inside the Tauri shell, so there is no data source.");
      return;
    }
    setError(null);
    try {
      const r = await startFixture();
      setReplay(r);
      setTarget({ source: "fixture", run: r.run });
    } catch (e) {
      setError(String(e));
    }
  }, []);
  const open = useCallback((run: string) => {
    setError(null);
    setTarget({ source: "runs", run });
  }, []);
  useEffect(() => {
    void replayFixture();
    void refresh();
  }, [replayFixture, refresh]);

  const source = target?.source ?? null;
  const invoke = useMemo(() => (source ? bridgeFor(source) : null), [source]);
  return { source, run: target?.run ?? null, invoke, replay, runs, error, refresh, replayFixture, open };
}

export type RunSource = ReturnType<typeof useRunSource>;
