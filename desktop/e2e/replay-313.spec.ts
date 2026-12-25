// The Replay and Compare workspace (#314) over a recorded run: step through it and put two side by
// side.
import { expect, test } from "./replay";

test("a recorded run is stepped back and forward, and compared with another", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("combobox", { name: "Recorded runs" }).selectOption("run-delegation");
  await page.getByRole("navigation", { name: "Workspaces" }).getByRole("button", { name: "Replay & Compare" }).click();
  const replay = page.getByRole("region", { name: "Replay & Compare", exact: true });
  await expect(replay.getByText("runs no model and no tool")).toBeVisible();
  const where = replay.getByRole("toolbar", { name: "Playback" }).locator("output");
  await expect(where).toContainText(/^event (\d+) of \1,/);
  const total = Number((await where.textContent())!.match(/of (\d+)/)![1]);
  await replay.getByRole("button", { name: "Step back" }).click();
  await expect(where).toContainText(`event ${total - 1} of ${total}`);
  await replay.getByRole("button", { name: "Step forward" }).click();
  await expect(where).toContainText(`event ${total} of ${total}`);
  await expect(replay.getByRole("table", { name: "Provenance" })).toContainText("no journey-manifest.json");

  await replay.getByRole("button", { name: "Compare", exact: true }).click();
  await replay.getByRole("combobox", { name: "Run A" }).selectOption("run-delegation");
  await replay.getByRole("combobox", { name: "Run B" }).selectOption("run-denied");
  await replay.getByRole("toolbar", { name: "Runs to compare" }).getByRole("button", { name: "Compare" }).click();
  await expect(replay.getByText("No evaluation result for either run").first()).toBeVisible();
});
