// @vitest-environment jsdom
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { Shell } from "./Shell";

const workspaces = ["Workflow", "Run", "Trace"].map((label) => ({ id: label.toLowerCase(), label, render: () => <p>{label} body</p> }));
const box = () => screen.getByRole("combobox", { name: "Command" });
const names = () => screen.getAllByRole("option").map((o) => o.textContent);

describe("command palette (#313)", () => {
  it("lists the workspaces, the shell's own commands and what the app adds, filtered by every word", async () => {
    const user = userEvent.setup();
    const run = vi.fn();
    render(<Shell workspaces={workspaces} commands={[{ id: "open:a", label: "Open recorded run a-one", run }]} />);
    await user.keyboard("{Control>}k{/Control}");
    expect(names()).toEqual(["Go to Workflow", "Go to Run", "Go to Trace", "Toggle light and dark theme", "Show or hide keyboard shortcuts", "Open recorded run a-one"]);
    await user.type(box(), "one open");
    expect(names()).toEqual(["Open recorded run a-one"]);
    await user.keyboard("{Enter}");
    expect(screen.queryByRole("dialog")).toBeNull();
    await vi.waitFor(() => expect(run).toHaveBeenCalledTimes(1));
  });

  it("says when nothing matches and runs nothing", async () => {
    const user = userEvent.setup();
    render(<Shell workspaces={workspaces} />);
    await user.keyboard("{Meta>}k{/Meta}");
    await user.type(box(), "no such thing");
    expect(screen.queryByRole("option")).toBeNull();
    expect(screen.getByText("No command matches.")).toBeVisible();
    await user.keyboard("{Enter}{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("keeps the other shortcuts out of the way while it is open", async () => {
    const user = userEvent.setup();
    render(<Shell workspaces={workspaces} />);
    await user.keyboard("{Control>}k{/Control}{Control>}3{/Control}");
    expect(screen.getByRole("button", { name: "Workflow", hidden: true })).toHaveAttribute("aria-current", "page");
  });
});
