// The numbers of a node and the kept text of an event, for the inspector (#311). Every label of a
// missing number comes from Rust, so it reads as the TUI does.
import { useEffect, useRef, useState } from "react";
import type { MetricsDto } from "../../../../crates/busfactory-bridge/bindings/MetricsDto";
import type { TranscriptDto } from "../../../../crates/busfactory-bridge/bindings/TranscriptDto";
import { loadMetrics, loadTranscript } from "../../../../crates/busfactory-bridge/ts/bridge";
import { useTrace } from "./context";

/** Rust walks the run for these, so a busy run is asked at most this often. */
const REFRESH_MS = 1000;

export function Metrics({ title, attempt, driver }: { title: string; attempt: string; driver: string | null }) {
  const { run, invoke, graph } = useTrace();
  const node = driver === null ? undefined : graph?.nodes.get(`${attempt}/${driver}`);
  // A driver's numbers are asked again when its node changes, an attempt's when the run grows.
  const stamp = node ?? graph?.events;
  const id = JSON.stringify([run, attempt, driver]);
  const [found, setFound] = useState<{ id: string; metrics: MetricsDto } | { id: string; error: string } | null>(null);
  const asked = useRef({ id: "", at: 0 });
  useEffect(() => {
    if (!run || !invoke) return;
    let stop = false;
    // The same due time however often the run changes meanwhile, so it cannot be put off forever.
    const wait = asked.current.id === id ? Math.max(0, asked.current.at + REFRESH_MS - Date.now()) : 0;
    const timer = setTimeout(() => {
      asked.current = { id, at: Date.now() };
      loadMetrics(invoke, run, attempt, driver).then(
        (metrics) => !stop && setFound({ id, metrics }),
        (e) => !stop && setFound({ id, error: String(e) }),
      );
    }, wait);
    return () => {
      stop = true;
      clearTimeout(timer);
    };
  }, [run, invoke, attempt, driver, id, stamp]);
  const now = found?.id === id ? found : null;
  return (
    <section aria-label={title}>
      <h3>{title}</h3>
      {now && "error" in now && <p>Metrics unavailable: {now.error}</p>}
      {now && "metrics" in now && (
        <dl>
          <dt>duration</dt><dd>{now.metrics.duration}</dd>
          <dt>tool calls</dt><dd>{now.metrics.tools}, {now.metrics.tools_failed} failed</dd>
          <dt>retries</dt><dd>{now.metrics.retries}</dd>
          {now.metrics.usage.map((m) => (
            <div key={m.name} className="metric">
              <dt>{m.name}</dt>
              <dd>
                {m.text}
                {m.quality && <span className="muted"> ({m.quality}, {m.source})</span>}
              </dd>
            </div>
          ))}
        </dl>
      )}
    </section>
  );
}

/** The line with redaction marks and the found text picked out. Plain text nodes only. */
function Line({ text, find }: { text: string; find: string }) {
  const escaped = find.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const parts = text.split(new RegExp(`(\\[redacted:[^\\]]*\\]${escaped && `|${escaped}`})`, "gi"));
  return (
    <>
      {parts.map((p, i) => (i % 2 ? <mark key={i} data-redacted={p.startsWith("[redacted:")}>{p}</mark> : p))}
    </>
  );
}

export function Transcript({ eventId }: { eventId: string }) {
  const { run, invoke } = useTrace();
  const [offset, setOffset] = useState(0);
  const [find, setFind] = useState("");
  const [copied, setCopied] = useState<string | null>(null);
  const [found, setFound] = useState<{ page: TranscriptDto } | { error: string } | null>(null);
  useEffect(() => {
    if (!run || !invoke) return;
    let stop = false;
    loadTranscript(invoke, run, eventId, offset).then(
      (page) => !stop && setFound({ page }),
      (e) => !stop && setFound({ error: String(e) }),
    );
    return () => void (stop = true);
  }, [run, invoke, eventId, offset]);
  const page = found && "page" in found ? found.page : null;
  const copy = () => {
    const write = navigator.clipboard?.writeText(eventId) ?? Promise.reject(new Error("no clipboard"));
    write.then(() => setCopied("Copied"), () => setCopied("Copy failed, select the id above"));
  };
  return (
    <section aria-label="Event">
      <h3>Event</h3>
      <p>
        <code>{eventId}</code>{" "}
        <button type="button" className="chip" onClick={copy}>Copy event id</button>{" "}
        <span role="status">{copied}</span>
      </p>
      {found && "error" in found && <p>Transcript unavailable: {found.error}</p>}
      {page && (
        <>
          <p className="muted">from {page.origin}, {page.visibility}. Redacted before it reaches this window.</p>
          {page.note && <p>{page.note}</p>}
          {page.total_lines > 0 && (
            <>
              <input type="search" aria-label="Find in transcript" placeholder="Find in transcript" value={find} onChange={(e) => setFind(e.target.value)} />
              <pre className="transcript" data-origin={page.origin} aria-label="Transcript" tabIndex={0}>
                {page.lines.map((l, i) => (
                  <div key={page.offset + i}>
                    <Line text={l} find={find} />
                  </div>
                ))}
              </pre>
            </>
          )}
          {page.total_lines > page.lines.length && (
            <p>
              <button type="button" className="chip" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - 200))}>Earlier lines</button>{" "}
              <button type="button" className="chip" disabled={page.offset + page.lines.length >= page.total_lines} onClick={() => setOffset(offset + 200)}>Later lines</button>{" "}
              lines {page.offset + 1} to {page.offset + page.lines.length} of {page.total_lines}
            </p>
          )}
        </>
      )}
    </section>
  );
}
