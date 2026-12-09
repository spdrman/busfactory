// What is being followed: the fixture replay (the start-up default) or a recorded run. The last
// recorded run that was open is opened again at the next start, while it is still there.
import { useCallback, useEffect, useMemo, useState } from "react";
import type { RunDto } from "../../../../crates/busfactory-bridge/bindings/RunDto";
import { listRuns } from "../../../../crates/busfactory-bridge/ts/bridge";
import { bridgeFor, inTauri, startFixture, type Replay, type Source } from "../../data/ipc";
import { loadPref, savePref } from "../../shell/prefs";

const isRun = (v: unknown): v is string | null => v === null || typeof v === "string";

export function useRunSource() {
  const [target, setTarget] = useState<{ source: Source; run: string } | null>(null);
  const [replay, setReplay] = useState<Replay | null>(null);
  const [runs, setRuns] = useState<RunDto[]>([]);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    if (inTauri()) await listRuns(bridgeFor("runs")).then(setRuns, (e) => setError(String(e)));
  }, []);
  // `startUp`: nobody asked for it, so a run picked while it was loading stays, saved choice and all.
  const replayFixture = useCallback(async (startUp = false) => {
    if (!inTauri()) {
      setError("This page is not running inside the Tauri shell, so there is no data source.");
      return;
    }
    setError(null);
    try {
      const r = await startFixture();
      setReplay(r);
      setTarget((t) => {
        if (startUp && t) return t;
        savePref("run", null);
        return { source: "fixture", run: r.run };
      });
    } catch (e) {
      setError(String(e));
    }
  }, []);
  const open = useCallback((run: string) => {
    setError(null);
    savePref("run", run);
    setTarget({ source: "runs", run });
  }, []);
  useEffect(() => {
    const last = loadPref("run", null, isRun);
    if (last === null || !inTauri()) {
      void replayFixture(true);
      void refresh();
      return;
    }
    void listRuns(bridgeFor("runs")).then(
      (found) => {
        setRuns(found);
        if (found.some((r) => r.id === last)) open(last);
        else void replayFixture(true);
      },
      () => void replayFixture(true),
    );
  }, [replayFixture, refresh, open]);

  const source = target?.source ?? null;
  const invoke = useMemo(() => (source ? bridgeFor(source) : null), [source]);
  return { source, run: target?.run ?? null, invoke, replay, runs, error, refresh, replayFixture, open };
}

export type RunSource = ReturnType<typeof useRunSource>;
