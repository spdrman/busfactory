// Inspecting a run: open it, read its graph, follow the selection across panes, and reopen it.
import type { Page } from "@playwright/test";
import { expect, REPLAY_RUN, test } from "./replay";

const runs = (page: Page) => page.getByRole("combobox", { name: "Recorded runs" });
const nav = (page: Page, name: string) => page.getByRole("navigation", { name: "Workspaces" }).getByRole("button", { name });
const region = (page: Page, name: string) => page.getByRole("region", { name, exact: true });

test("starts on the fixture replay and says it is not a live run", async ({ page, host }) => {
  await page.goto("/");
  await expect(page.getByRole("status").filter({ hasText: "Recorded fixture, not a live run" })).toBeVisible();
  await nav(page, "Run").click();
  await expect(region(page, "Run").getByRole("button", { name: /^Driver / })).toHaveCount(3);
  await expect(region(page, "Run").getByRole("status")).toContainText("3 of 3 drivers shown");
  expect(REPLAY_RUN).toContain("fixture-");
  // The app reaches the host through its granted commands and nothing else.
  expect([...new Set(host.invoked)].sort()).toEqual(["bridge", "designer", "fixture_start"]);
});

test("opens a recorded run offline and shows the evidence behind an edge", async ({ page }) => {
  await page.goto("/");
  await runs(page).selectOption("run-delegation");
  await expect(page.getByText("read from this machine's traces")).toBeVisible();
  await nav(page, "Run").click();
  const run = region(page, "Run");
  await run.getByRole("button", { name: /^Delegation edge to .*: observed, cross-checked/ }).first().click();
  const inspector = run.getByTestId("inspector");
  await expect(inspector.getByRole("heading", { name: "Delegation edge" })).toBeVisible();
  await expect(inspector.getByRole("list", { name: "Supporting event ids" }).getByRole("listitem").first()).toContainText("observed/");
});

test("a pick in the timeline is the same pick in the graph and the details", async ({ page }) => {
  await page.goto("/");
  await runs(page).selectOption("run-delegation");
  await nav(page, "Trace").click();
  const trace = region(page, "Trace");
  // The list opens on its first rows and then jumps to its newest one, the 40th here. A row picked
  // before that leaves the page, and takes the focus with it.
  await expect(trace.getByRole("row", { name: /^Event 40,/ })).toBeInViewport();
  const last = await trace.getByRole("row", { name: /driver_started/ }).last().getAttribute("aria-label");
  const row = trace.getByRole("row", { name: last!, exact: true });
  await row.focus();
  await expect(row).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(row).toHaveAttribute("aria-selected", "true");
  const inspector = trace.getByTestId("inspector");
  const id = await inspector.locator("dt:text-is('id') + dd").textContent();
  await expect(trace.locator(".driver[data-selected='true']")).toContainText(id!.slice(0, 18));
  // The Run workspace shows the same selection.
  await nav(page, "Run").click();
  await expect(region(page, "Run").getByTestId("inspector")).toContainText(id!);
});

test("the trace workspace opens with every pane big enough to read", async ({ page }) => {
  await page.goto("/");
  await runs(page).selectOption("run-delegation");
  await nav(page, "Trace").click();
  const trace = region(page, "Trace");
  await expect(trace.getByRole("button", { name: /^Driver / })).toHaveCount(3);
  const height = async (of: string) => (await trace.locator(of).first().boundingBox())!.height;
  // The dock was built while this workspace was hidden, and must not keep the sizes of nothing.
  expect(await height(".graph__canvas")).toBeGreaterThan(150);
  expect(await height("[data-testid='inspector']")).toBeGreaterThan(200);
});

test("the controls inside the dock follow the app's colour scheme", async ({ page }) => {
  await page.goto("/");
  await nav(page, "Trace").click();
  const scheme = (of: ReturnType<Page["locator"]>) => of.evaluate((e) => getComputedStyle(e).colorScheme);
  const inDock = region(page, "Trace").getByRole("combobox", { name: "Evidence", exact: true });
  // WebKit draws a select from the colour scheme: a dark one under a light theme hides its text.
  expect(await scheme(inDock)).toBe(await scheme(runs(page)));
});

test("switching between runs never shows one run's drivers under the other's name", async ({ page }) => {
  await page.goto("/");
  await nav(page, "Run").click();
  const run = region(page, "Run");
  await runs(page).selectOption("run-delegation");
  // The canvas is fitted a couple of frames after the first drivers are drawn, which moves them all.
  // A click that straddles that move is lost.
  await expect(run.locator(".react-flow__viewport")).not.toHaveCSS("transform", "matrix(1, 0, 0, 1, 0, 0)");
  await run.getByRole("button", { name: /^Driver / }).first().click();
  const first = await run.getByTestId("inspector").locator("dt:text-is('id') + dd").textContent();
  await runs(page).selectOption("run-denied");
  await expect(run.getByTestId("inspector")).toContainText("Pick a driver");
  await expect(run.getByText(first!.slice(0, 18))).toHaveCount(0);
  await runs(page).selectOption("run-delegation");
  await expect(run.getByText(first!.slice(0, 18)).first()).toBeVisible();
});

test("a cancelled run reads as cancelled", async ({ page }) => {
  await page.goto("/");
  await expect(runs(page).locator("option[value='run-cancelled']")).toContainText("cancelled");
  await runs(page).selectOption("run-cancelled");
  await nav(page, "Run").click();
  await expect(region(page, "Run").getByTestId("inspector")).toContainText("cancelled");
});

test("a reload reopens the same run, workspace and theme", async ({ page }) => {
  await page.goto("/");
  await runs(page).selectOption("run-delegation");
  await nav(page, "Trace").click();
  await page.keyboard.press("Control+Shift+L");
  const theme = await page.locator("html").getAttribute("data-theme");
  await page.reload();
  await expect(runs(page)).toHaveValue("run-delegation");
  await expect(nav(page, "Trace")).toHaveAttribute("aria-current", "page");
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme!);
  // Asking for the fixture again forgets the saved run.
  await page.getByRole("button", { name: "Replay fixture" }).click();
  await expect(page.getByRole("status").filter({ hasText: "Recorded fixture" })).toBeVisible();
  await page.reload();
  await expect(page.getByRole("status").filter({ hasText: "Recorded fixture" })).toBeVisible();
});
