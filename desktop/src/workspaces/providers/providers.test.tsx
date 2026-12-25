// @vitest-environment jsdom
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { ControlsDto } from "../../../../crates/busfactory-bridge/bindings/ControlsDto";
import type { ProvidersDto } from "../../../../crates/busfactory-bridge/bindings/ProvidersDto";
import type { ScheduledRunDto } from "../../../../crates/busfactory-bridge/bindings/ScheduledRunDto";
import type { ControlsApi } from "../../data/controls";
import { ProvidersWorkspace } from ".";

const providers: ProvidersDto = {
  problem: null,
  policy: { jev_revision: "rev-1", runtimes: [], require_signature: false, allow_publishers: null, extra_clis: [], revocations: 0 },
  providers: [
    {
      id: "org.devshell.busfactory.codex-cli",
      name: "Codex CLI",
      provider: "OpenAI",
      version: "0.1.0",
      blocked: null,
      publisher: "devshell",
      publisher_url: "https://devshell.org",
      source_url: "https://example.org/src",
      license: "MIT",
      content_hash: "sha256-tree-v1:ab",
      signed_by: null,
      pinned: false,
      quarantined: [],
      policy_owner: "devshell",
      policy_reviewed: "2026-11-15",
      cli_names: ["codex"],
      cli_versions: ">=0.167.0, <0.168.0",
      launch_line: "codex exec --json",
      capabilities: [{ name: "session_resume", support: "unsupported", reason: null }],
      auth_owner: "vendor_cli",
      auth_access: "forbidden",
      sign_in_command: "codex login",
      status_command: "codex login status",
      usage_quality: "reported",
      summary: "<img src=x onerror=alert(1)>",
      links: [{ label: "Bad", url: "javascript:alert(1)" }],
    },
  ],
};

const run: ScheduledRunDto = {
  id: "0189",
  route: "hand",
  state: "waiting_approval",
  live: false,
  ours: false,
  resume_blocked: "answer the held stop below",
  answer_blocked: null,
  cancel_blocked: "no process is running it",
  stops: [{ key: "search", status: "waiting_approval", detail: null, holds: [{ id: "driver_handoff:general->search", text: "send the output of general to search" }] }],
  decisions: [{ stop: "search", reason_code: "preferred", runtime: "busfactory", mode: "busfactory_managed", source: "jev_deterministic", evidence: ["risk:read_only"] }],
  problem: null,
};

const controls: ControlsDto = {
  project: "demo",
  routes: [
    { name: "hand", scope: "project", runtimes: ["busfactory"], start_blocked: null },
    { name: "vendor", scope: "user", runtimes: ["cli.codex"], start_blocked: "cli.codex needs the extension, which is not installed" },
  ],
  runs: [run],
  worktrees: [],
  launches: [],
};

const api = () => ({
  providers: vi.fn(async () => providers),
  probe: vi.fn(async (id: string) => ({ id, cli_version: "0.167.0", problem: null, capabilities: [{ name: "session_resume", support: "unsupported", reason: "the CLI's --help does not list it" }] })),
  runs: vi.fn(async () => controls),
  start: vi.fn(async () => {}),
  resume: vi.fn(async () => {}),
  cancel: vi.fn(async () => {}),
});

const shown = async (fake: ControlsApi) => {
  render(<ProvidersWorkspace api={fake} every={60_000} />);
  return within(await screen.findByRole("article", { name: "Journey hand 0189" }));
};

describe("providers workspace (#312)", () => {
  it("disables every control that cannot work and describes it with the host's reason", async () => {
    const card = await shown(api());
    for (const [name, why] of [
      ["Resume", "answer the held stop below"],
      ["Cancel", "no process is running it"],
    ]) {
      const button = card.getByRole("button", { name });
      expect(button).toBeDisabled();
      expect(button).toHaveAccessibleDescription(why);
    }
    await userEvent.selectOptions(screen.getByLabelText("Route"), "vendor");
    const start = screen.getByRole("button", { name: "Start journey" });
    expect(start).toBeDisabled();
    expect(start).toHaveAccessibleDescription(/not installed/);
  });

  it("sends the approval with exactly the holds the person was shown", async () => {
    const fake = api();
    const card = await shown(fake);
    expect(card.getByText("send the output of general to search")).toBeVisible();
    await userEvent.click(card.getByRole("button", { name: "Approve search once" }));
    expect(fake.resume).toHaveBeenCalledWith("0189", { kind: "approve", stop: "search", holds: ["driver_handoff:general->search"] });
  });

  it("starts the chosen route with the typed task, and shows what the host refused", async () => {
    const fake = api();
    fake.start.mockRejectedValue("4 runs are already going from this app");
    await shown(fake);
    expect(screen.getByRole("button", { name: "Start journey" })).toBeDisabled();
    await userEvent.type(screen.getByLabelText("Task"), "look around");
    await userEvent.click(screen.getByRole("button", { name: "Start journey" }));
    expect(fake.start).toHaveBeenCalledWith("hand", "look around");
    expect(await screen.findByRole("alert")).toHaveTextContent("already going");
  });

  it("shows routing decisions, sign-in ownership and the checked CLI version", async () => {
    const fake = api();
    const card = await shown(fake);
    expect(card.getByText("jev_deterministic")).toBeInTheDocument();
    const codex = within(screen.getByRole("article", { name: "Codex CLI" }));
    expect(codex.getByText("codex login status")).toBeInTheDocument();
    expect(codex.getByText("unsigned")).toBeInTheDocument();
    await userEvent.click(codex.getByRole("button", { name: "Check codex" }));
    expect(fake.probe).toHaveBeenCalledWith("org.devshell.busfactory.codex-cli");
    expect(await codex.findByText("the CLI's --help does not list it")).toBeInTheDocument();
  });

  it("renders an extension's text as text and an unsafe link as no link", async () => {
    await shown(api());
    const codex = screen.getByRole("article", { name: "Codex CLI" });
    expect(within(codex).getByText("<img src=x onerror=alert(1)>")).toBeInTheDocument();
    expect(codex.querySelector("img")).toBeNull();
    expect(within(codex).queryByRole("link", { name: /Bad/ })).toBeNull();
  });

  it("says there is nothing to show without a host", () => {
    render(<ProvidersWorkspace api={null} />);
    expect(screen.getByRole("status")).toHaveTextContent("desktop host");
  });
});
