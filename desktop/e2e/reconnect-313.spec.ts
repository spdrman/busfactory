// A run that moves while it is watched: it grows, the host drops out and comes back, and the trace
// is replaced underneath the cursor.
import type { Page } from "@playwright/test";
import { expect, test } from "./replay";

async function watchLive(page: Page) {
  await page.goto("/");
  await page.getByRole("combobox", { name: "Recorded runs" }).selectOption("run-live");
  await page.getByRole("navigation", { name: "Workspaces" }).getByRole("button", { name: "Run" }).click();
  return page.getByRole("region", { name: "Run", exact: true });
}
const count = (run: ReturnType<Page["getByRole"]>, what: string) => run.getByTestId("inspector").locator(`dt:text-is('${what}') + dd`);

test("an open run picks up what is appended, and keeps the selection", async ({ page, host }) => {
  const run = await watchLive(page);
  await expect(count(run, "events")).toHaveText("8");
  await run.getByRole("button", { name: /^Driver / }).first().click();
  host.stage = 1;
  await expect(count(run, "events")).toHaveText("18");
  host.stage = 2;
  await expect(count(run, "events")).toHaveText("29");
  await expect(run.getByRole("button", { name: /^Driver / })).toHaveCount(3);
  await expect(run.locator(".driver[data-selected='true']")).toHaveCount(1);
});

test("a host that drops out is reported, and the report goes when it comes back", async ({ page, host }) => {
  const run = await watchLive(page);
  await expect(count(run, "events")).toHaveText("8");
  host.fail = "the host is not answering";
  await expect(run.getByRole("alert")).toContainText("the host is not answering");
  // What was already read stays on screen.
  await expect(count(run, "events")).toHaveText("8");
  host.fail = null;
  await expect(run.getByRole("alert")).toHaveCount(0);
});

test("the same for a run that has ended, where nothing new will arrive", async ({ page, host }) => {
  await page.goto("/");
  await page.getByRole("combobox", { name: "Recorded runs" }).selectOption("run-delegation");
  await page.getByRole("navigation", { name: "Workspaces" }).getByRole("button", { name: "Run" }).click();
  const run = page.getByRole("region", { name: "Run", exact: true });
  await expect(run.getByRole("button", { name: /^Driver / }).first()).toBeVisible();
  host.fail = "the host is not answering";
  await expect(run.getByRole("alert")).toContainText("the host is not answering");
  host.fail = null;
  await expect(run.getByRole("alert")).toHaveCount(0);
});

test("a replaced trace is read again from the start", async ({ page, host }) => {
  const run = await watchLive(page);
  await expect(count(run, "events")).toHaveText("8");
  host.stage = 2;
  host.replaced = "run-live";
  await expect(count(run, "events")).toHaveText("29");
  expect(host.replaced).toBeNull();
  await expect(run.getByRole("alert")).toHaveCount(0);
});
