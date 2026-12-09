// Providers workspace (#312): the installed extensions, the policies, and the runs the host lets
// the person start, carry on, approve and cancel. Provider credentials stay in Rust and in the
// vendor CLIs; nothing here ever receives one.
import { useCallback, useEffect, useState } from "react";
import type { ControlsDto } from "../../../../crates/busfactory-bridge/bindings/ControlsDto";
import type { ProbeDto } from "../../../../crates/busfactory-bridge/bindings/ProbeDto";
import type { ProvidersDto } from "../../../../crates/busfactory-bridge/bindings/ProvidersDto";
import { controlsApi, type ControlsApi } from "../../data/controls";
import { inTauri } from "../../data/ipc";
import { StateNotice } from "../../shell/StateNotice";
import { useOnScreen } from "../../shell/useOnScreen";
import { ProviderList } from "./ProviderList";
import { RunsView } from "./RunsView";

export function ProvidersWorkspace({ api = inTauri() ? controlsApi : null, every = 2000 }: { api?: ControlsApi | null; every?: number }) {
  const [ref, onScreen] = useOnScreen();
  const [providers, setProviders] = useState<ProvidersDto | null>(null);
  const [runs, setRuns] = useState<ControlsDto | null>(null);
  const [probes, setProbes] = useState<Record<string, ProbeDto>>({});
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const refresh = useCallback(async () => {
    if (!api) return;
    try {
      const [p, r] = await Promise.all([api.providers(), api.runs()]);
      setProviders(p);
      setRuns(r);
    } catch (e) {
      setError(String(e));
    }
  }, [api]);

  // Only while it is on screen: reading the store and replaying journals is not free.
  useEffect(() => {
    if (!onScreen) return;
    void refresh();
    const timer = setInterval(() => void refresh(), every);
    return () => clearInterval(timer);
  }, [onScreen, refresh, every]);

  const act = async (what: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await what();
    } catch (e) {
      setError(String(e));
    }
    await refresh();
    setBusy(false);
  };

  return (
    <div className="panel providers" ref={ref}>
      {!api && (
        <StateNotice kind="empty" title="No provider data here">
          Providers and runs are read by the desktop host, which is not running behind this page.
        </StateNotice>
      )}
      {error && <p role="alert" className="problem">{error}</p>}
      {api && runs && (
        <RunsView
          view={runs}
          actions={{
            busy,
            start: (workflow, task) => void act(() => api.start(workflow, task)),
            resume: (run, answer) => void act(() => api.resume(run, answer)),
            cancel: (run) => void act(() => api.cancel(run)),
          }}
        />
      )}
      {api && providers && (
        <ProviderList
          view={providers}
          probes={probes}
          onProbe={(id) =>
            void act(async () => {
              const found = await api.probe(id);
              setProbes((all) => ({ ...all, [id]: found }));
            })
          }
        />
      )}
    </div>
  );
}
