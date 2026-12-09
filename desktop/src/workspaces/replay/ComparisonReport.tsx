import type { ComparisonDto } from "../../../../crates/busfactory-bridge/bindings/ComparisonDto";
import { Cell } from "./Cell";

// Every word of the verdict, the claim and the caveats comes from Rust.
export function ComparisonReport({ result }: { result: ComparisonDto }) {
  return (
    <>
      <p role="status">{result.verdict}</p>
      <p>{result.claim}</p>
      {result.caveats.map((c) => (
        <p key={c} role="alert" className="timeline__error">{c}</p>
      ))}
      {result.sections.map((s) => (
        <table key={s.title}>
          <caption>{s.title}</caption>
          <thead>
            <tr><th>Fact</th><th>A: {result.a}</th><th>B: {result.b}</th><th>{s.title === "Environment" ? "Verdict" : "B minus A"}</th></tr>
          </thead>
          <tbody>
            {s.rows.map((r) => (
              <tr key={r.name}>
                <th scope="row">{r.name}</th>
                <Cell cell={r.a} />
                <Cell cell={r.b} />
                {r.verdict ? <td>{r.verdict}</td> : <Cell cell={r.change} />}
              </tr>
            ))}
          </tbody>
        </table>
      ))}
    </>
  );
}
