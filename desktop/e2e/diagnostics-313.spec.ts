// The Diagnostics tab (#315): each suggestion comes with the recorded events behind it, a pick of one
// shows the recording at that point, and rejecting sends nothing.
import { expect, test } from "./replay";

test("a suggestion leads to its evidence in the replay, and can be rejected and restored", async ({ page, host }) => {
  await page.goto("/");
  await page.getByRole("combobox", { name: "Recorded runs" }).selectOption("run-live");
  await page.getByRole("navigation", { name: "Workspaces" }).getByRole("button", { name: "Replay & Compare" }).click();
  const workspace = page.getByRole("region", { name: "Replay & Compare", exact: true });
  const tab = workspace.getByRole("group", { name: "Replay, compare or diagnose" }).getByRole("button", { name: "Diagnostics" });
  await tab.click();
  await expect(workspace.getByText("3 of 3 suggestions loaded")).toBeVisible();
  await expect(workspace.getByText("No evaluation result for this run")).toBeVisible();
  const first = workspace.getByRole("article", { name: "A delegation with no tool call" }).first();
  await expect(first).toContainText("ran no tool call");
  await first.getByRole("button", { name: /^event 3: / }).click();
  await expect(workspace.getByRole("toolbar", { name: "Playback" }).locator("output")).toContainText("event 3 of 8");

  await tab.click();
  const asked = host.invoked.length;
  await first.getByRole("button", { name: "Reject" }).click();
  await expect(workspace.getByRole("article")).toHaveCount(2);
  await workspace.getByRole("button", { name: "Restore 1 rejected" }).click();
  await expect(workspace.getByRole("article")).toHaveCount(3);
  // Rejecting is the view's own note: the host heard nothing about it.
  expect(host.invoked.slice(asked).filter((c) => c !== "bridge")).toEqual([]);
});
