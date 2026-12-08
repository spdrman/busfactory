// The Phase 2 exit gate (#313) in one sitting: author a workflow, launch it, watch it run, say yes
// to its held step, cancel a second run and reopen the first. Rust answered every call here when the
// recording was made (recordings_313.rs); e2e/shell/ drives the same path against the real host.
import type { Page } from "@playwright/test";
import { expect, HELD_DESIGNS, test } from "./replay";

const nav = (page: Page, name: string) => page.getByRole("navigation", { name: "Workspaces" }).getByRole("button", { name });
const region = (page: Page, name: string) => page.getByRole("region", { name, exact: true });
const card = (page: Page, workflow: string, id: string) => page.getByRole("article", { name: `Run ${workflow} ${id}` });

test("a workflow is authored, launched, watched, approved, cancelled and reopened", async ({ page, host }) => {
  host.designs = HELD_DESIGNS;
  await page.goto("/");

  const flow = region(page, "Workflow");
  const review = flow.getByRole("button", { name: "Review changes" });
  await flow.getByRole("button", { name: "New", exact: true }).click();
  await expect(review).toBeEnabled();
  await flow.getByRole("textbox", { name: "Name" }).fill("e2e-gate");
  await expect(review).toBeEnabled();
  await flow.getByRole("textbox", { name: "Prompt" }).fill("Ship {{input}}");
  await expect(review).toBeEnabled();
  await flow.getByRole("group", { name: "Hold for a person's yes" }).getByRole("checkbox", { name: "shell" }).check();
  await expect(review).toBeEnabled();
  await review.click();
  await flow.getByRole("button", { name: "Write file" }).click();
  await expect(flow.getByRole("status").filter({ hasText: "Saved e2e-gate." })).toBeVisible();

  await nav(page, "Providers").click();
  const providers = region(page, "Providers");
  const start = providers.getByRole("region", { name: "Start a run" });
  await start.getByRole("combobox", { name: "Workflow" }).selectOption("e2e-gate");
  await start.getByRole("textbox", { name: "Task" }).fill("the release");
  await start.getByRole("button", { name: "Start run" }).click();
  const first = card(page, "e2e-gate", host.runId(0));
  await expect(first.getByRole("heading")).toContainText("waiting");
  await expect(first).toContainText("let the step use shell");

  // The graph and the timeline fill while the run's trace grows.
  await page.getByRole("combobox", { name: "Recorded runs" }).selectOption("run-live");
  await nav(page, "Run").click();
  const events = region(page, "Run").getByTestId("inspector").locator("dt:text-is('events') + dd");
  await expect(events).toHaveText("8");
  host.stage = 1;
  await expect(events).toHaveText("18");
  host.stage = 2;
  await expect(events).toHaveText("29");
  await expect(region(page, "Run").getByRole("button", { name: /^Agent / })).toHaveCount(3);
  await nav(page, "Trace").click();
  await expect(region(page, "Trace").getByRole("row", { name: /agent_started/ }).first()).toBeVisible();

  await nav(page, "Providers").click();
  await first.getByRole("button", { name: /^Approve .* once$/ }).click();
  await expect(first.getByRole("heading")).toContainText("completed");

  await start.getByRole("combobox", { name: "Workflow" }).selectOption("e2e-review");
  await start.getByRole("textbox", { name: "Task" }).fill("the diff");
  await start.getByRole("button", { name: "Start run" }).click();
  const second = card(page, "e2e-review", host.runId(1));
  await expect(second).toContainText("running from this app");
  await second.getByRole("button", { name: "Cancel" }).click();
  await expect(second.getByRole("heading")).toContainText("cancelled");

  // Reopened: the first run is still there and still completed, and its trace is still open.
  await page.reload();
  await expect(page.getByRole("combobox", { name: "Recorded runs" })).toHaveValue("run-live");
  await nav(page, "Providers").click();
  await expect(first.getByRole("heading")).toContainText("completed");
  await nav(page, "Run").click();
  await expect(events).toHaveText("29");
  expect(host.controlled).toBe(4);
});
