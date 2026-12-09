import type { CapabilityDto } from "../../../../crates/busfactory-bridge/bindings/CapabilityDto";
import type { ProbeDto } from "../../../../crates/busfactory-bridge/bindings/ProbeDto";
import type { ProviderDto } from "../../../../crates/busfactory-bridge/bindings/ProviderDto";
import type { ProvidersDto } from "../../../../crates/busfactory-bridge/bindings/ProvidersDto";
import { ExternalLink } from "../../shell/ExternalLink";
import { Control } from "./Control";

// Everything here is text from an extension's manifest or from the host. A manifest's links go
// through ExternalLink; nothing from a package is rendered as markup or run.
function Card({ p, probe, onProbe }: { p: ProviderDto; probe?: ProbeDto; onProbe: () => void }) {
  const capabilities: CapabilityDto[] = probe && !probe.problem ? probe.capabilities : p.capabilities;
  return (
    <article className="card" aria-label={p.name}>
      <h3>
        {p.name} <span className="muted">{p.provider}, extension {p.version ?? "none active"}</span>
      </h3>
      {p.blocked ? <p className="problem">Cannot run: {p.blocked}</p> : <p>Installed and allowed to run.</p>}
      {p.summary && <p>{p.summary}</p>}
      {p.links.map((l) => (
        <p key={l.url}>
          <ExternalLink href={l.url}>{l.label}</ExternalLink>
        </p>
      ))}
      <dl>
        <dt>CLI version</dt>
        <dd>
          {probe?.cli_version ?? "not checked"} (written for {p.cli_versions}){" "}
          <Control label={`Check ${p.cli_names.join(" or ")}`} blocked={p.blocked} onClick={onProbe} />
          {probe?.problem && <span className="problem"> {probe.problem}</span>}
        </dd>
        <dt>Sign-in</dt>
        <dd>
          Owned by the CLI ({p.auth_owner}, credential access {p.auth_access}). busfactory records no sign-in state. Check with{" "}
          <code>{p.status_command}</code>, sign in with <code>{p.sign_in_command}</code>.
        </dd>
        <dt>Runs</dt>
        <dd>
          <code>{p.launch_line}</code>
        </dd>
        <dt>Publisher</dt>
        <dd>
          {p.publisher}, <ExternalLink href={p.publisher_url} />
        </dd>
        <dt>Source</dt>
        <dd>
          <ExternalLink href={p.source_url} /> ({p.license})
        </dd>
        <dt>Signature</dt>
        <dd>{p.signed_by ? `verified at install, key ${p.signed_by}` : "unsigned"}</dd>
        <dt>Content</dt>
        <dd>
          <code>{p.content_hash ?? "not verified"}</code>
          {p.pinned && " pinned"}
        </dd>
        <dt>Policy review</dt>
        <dd>
          {p.policy_owner}, {p.policy_reviewed}
        </dd>
        <dt>Usage figures</dt>
        <dd>{p.usage_quality}</dd>
        {p.quarantined.length > 0 && (
          <>
            <dt>Quarantined</dt>
            <dd className="problem">{p.quarantined.join("; ")}</dd>
          </>
        )}
      </dl>
      <details>
        <summary>Capabilities ({probe && !probe.problem ? "checked against the installed CLI" : "as declared"})</summary>
        <table>
          <tbody>
            {capabilities.map((c) => (
              <tr key={c.name}>
                <th scope="row">{c.name}</th>
                <td>{c.support.replace(/_/g, " ")}</td>
                <td>{c.reason}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </details>
    </article>
  );
}

export function ProviderList({ view, probes, onProbe }: { view: ProvidersDto; probes: Record<string, ProbeDto>; onProbe: (id: string) => void }) {
  const { policy } = view;
  return (
    <>
      <section aria-label="Installed extensions">
        <h2>Installed extensions</h2>
        {view.problem && <p role="alert" className="problem">{view.problem}</p>}
        {view.providers.length === 0 && (
          <p className="muted">
            None. Install one with <code>busfactory extensions install</code>.
          </p>
        )}
        {view.providers.map((p) => (
          <Card key={p.id} p={p} probe={probes[p.id]} onProbe={() => onProbe(p.id)} />
        ))}
      </section>
      <section aria-label="Policies">
        <h2>Policies</h2>
        <p className="muted">Read only here. The app makes no model call to decide a route.</p>
        <dl>
          <dt>Jev routing policy</dt>
          <dd>
            <code>{policy.jev_revision}</code>
          </dd>
          <dt>Signatures</dt>
          <dd>{policy.require_signature ? "required" : "not required"}</dd>
          <dt>Publishers</dt>
          <dd>{policy.allow_publishers?.join(", ") ?? "any"}</dd>
          <dt>Extra programs</dt>
          <dd>{policy.extra_clis.join(", ") || "none"}</dd>
          <dt>Local revocations</dt>
          <dd>{policy.revocations}</dd>
        </dl>
        <table>
          <thead>
            <tr>
              <th>Runtime</th>
              <th>Status</th>
              <th>Offers</th>
            </tr>
          </thead>
          <tbody>
            {policy.runtimes.map((r) => (
              <tr key={r.id}>
                <td>{r.id}</td>
                <td>{r.status}</td>
                <td className="wrap">{r.capabilities.join(", ")}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </section>
    </>
  );
}
