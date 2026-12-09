// @vitest-environment jsdom
// #309: the designer over a stand-in for the Rust commands (designer_309.rs tests the real ones).
// It asserts the protocol: nothing is written before the diff was shown and confirmed.
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeAll, describe, expect, it } from "vitest";
import type { DesignerCommand } from "../../../../crates/busfactory-bridge/bindings/DesignerCommand";
import type { DesignerReply } from "../../../../crates/busfactory-bridge/bindings/DesignerReply";
import type { Draft } from "../../../../crates/busfactory-bridge/bindings/Draft";
import { newDraft } from "./designer";
import { WorkflowWorkspace } from "./index";

// What React Flow's testing guide asks of jsdom.
beforeAll(() => {
  class Observer {
    constructor(private cb: ResizeObserverCallback) {}
    observe(target: Element) {
      this.cb([{ target } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  }
  class Matrix {
    m22 = 1;
  }
  Object.assign(globalThis, { ResizeObserver: Observer, DOMMatrixReadOnly: Matrix });
  Object.defineProperties(HTMLElement.prototype, { offsetHeight: { get: () => 600 }, offsetWidth: { get: () => 800 } });
  Object.assign(SVGElement.prototype, { getBBox: () => ({ x: 0, y: 0, width: 0, height: 0 }) });
});

function host() {
  const sent: DesignerCommand[] = [];
  const checkOf = (draft: Draft) => ({
    errors: draft.steps.some((s) => s.prompt === "") ? [{ step: 1, field: null, message: "the prompt is empty" }] : [],
    warnings: [],
    runnable_now: true,
    plan_only_because: null,
    notes: [],
    steps: [{ key: draft.steps[0].agent, plan_only: draft.steps[0].runtime === "busfactory" ? [] : ["a runtime other than busfactory"], approvals: [] }],
    plan_hash: null,
  });
  const answer = (command: DesignerCommand): DesignerReply => {
    switch (command.op) {
      case "list":
        return { kind: "listing", project: "demo", agents: [{ name: "general", description: "", model: "sonnet" }], workflows: [{ at: { scope: "project", name: "fix" }, bundle: null, description: "", error: null }] };
      case "open":
        return { kind: "opened", draft: newDraft("general"), check: checkOf(newDraft("general")) };
      case "check": {
        // Stands for a file whose gate would be new where it is saved to.
        const gate = command.to.name === "copy" ? "make" : null;
        const changed = JSON.stringify(command.draft) !== JSON.stringify(newDraft("general"));
        return { kind: "checked", current: "sha256:aa", check: checkOf(command.draft), new_gates: gate ? [gate] : [], diff: [{ change: changed ? "added" : "same", text: `model = "${command.draft.steps[0].model}"` }] };
      }
      case "save":
        return { kind: "saved", revision: "sha256:bb" };
      default:
        throw new Error(command.op);
    }
  };
  const invoke = async (json: string) => {
    const { command } = JSON.parse(json);
    sent.push(command);
    return JSON.stringify({ status: "ok", reply: answer(command) });
  };
  return { sent, invoke };
}

async function openFix() {
  const user = userEvent.setup();
  const h = host();
  render(<WorkflowWorkspace invoke={h.invoke} />);
  await screen.findByRole("option", { name: /^fix \(project\)/ });
  await user.selectOptions(screen.getByRole("combobox", { name: "Open" }), "0");
  await screen.findByRole("form", { name: "Step general" });
  return { user, ...h };
}

const writes = (sent: DesignerCommand[]) => sent.filter((c) => c.op === "save");

describe("workflow designer", () => {
  it("says it is a plan, not a recorded run", async () => {
    await openFix();
    expect(screen.getByText("Planned workflow.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Planned step general" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Review changes" })).toBeDisabled();
  });

  it("shows the diff before it writes, and sends the revision the diff was made against", async () => {
    const { user, sent } = await openFix();
    await user.type(screen.getByRole("textbox", { name: "Model" }), "opus");
    await waitFor(() => expect(screen.getByRole("button", { name: "Review changes" })).toBeEnabled());
    expect(writes(sent)).toEqual([]);
    await user.click(screen.getByRole("button", { name: "Review changes" }));
    const review = screen.getByRole("region", { name: "Review changes" });
    expect(review).toHaveTextContent('+ model = "opus"');
    expect(writes(sent)).toEqual([]);
    await user.click(within(review).getByRole("button", { name: "Write file" }));
    await screen.findByText("Saved fix.");
    expect(writes(sent)).toMatchObject([{ expected: "sha256:aa", to: { scope: "project", name: "fix" } }]);
  });

  it("shows a gate read only and writes nothing that would add one, or a draft with errors", async () => {
    const { user, sent } = await openFix();
    const gate = screen.getByRole("textbox", { name: /^Gate/ });
    expect(gate).toHaveAttribute("readonly");
    expect(gate).toHaveAccessibleDescription(/--allow gates/);
    await user.type(gate, "make");
    expect(gate).toHaveValue("");

    await user.clear(screen.getByRole("textbox", { name: "Name" }));
    await user.type(screen.getByRole("textbox", { name: "Name" }), "copy");
    await user.type(screen.getByRole("textbox", { name: "Model" }), "opus");
    await waitFor(() => expect(screen.getByRole("button", { name: "Review changes" })).toBeEnabled());
    await user.click(screen.getByRole("button", { name: "Review changes" }));
    expect(screen.getByRole("region", { name: "Review changes" })).toHaveTextContent("would add shell commands that run as you: make.");
    expect(screen.queryByRole("checkbox", { name: /shell commands/ })).toBeNull();
    expect(screen.getByRole("button", { name: "Write file" })).toBeDisabled();

    await user.click(screen.getByRole("button", { name: "Back to editing" }));
    await user.clear(screen.getByRole("textbox", { name: "Name" }));
    await user.type(screen.getByRole("textbox", { name: "Name" }), "fix");
    await user.clear(screen.getByRole("textbox", { name: "Prompt" }));
    await screen.findByText("error: step 1: the prompt is empty");
    await user.click(screen.getByRole("button", { name: "Review changes" }));
    expect(screen.getByRole("button", { name: "Write file" })).toBeDisabled();
    expect(writes(sent)).toEqual([]);
  });

  it("marks a step that does not run yet", async () => {
    const { user } = await openFix();
    await user.selectOptions(screen.getByRole("combobox", { name: "Runtime" }), "cli.codex");
    await screen.findByText("plan only: does not run yet");
  });

  it("has an honest empty state outside the desktop app", () => {
    render(<WorkflowWorkspace />);
    expect(screen.getByRole("status", { name: "No workflow open" })).toBeInTheDocument();
  });
});
