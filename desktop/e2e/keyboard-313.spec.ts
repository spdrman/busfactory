// The command palette, the shortcuts and where focus goes, driven from the keyboard in WebKit.
import type { Page } from "@playwright/test";
import { expect, test } from "./replay";

const nav = (page: Page, name: string) => page.getByRole("navigation", { name: "Workspaces" }).getByRole("button", { name });
const palette = (page: Page) => page.getByRole("dialog", { name: "Command palette" });

/** The shortcuts listen from an effect, so a key sent as the page appears can be lost. The banner
 * is drawn by a later one. */
async function ready(page: Page) {
  await page.goto("/");
  await expect(page.getByRole("status").filter({ hasText: "Recorded fixture" })).toBeVisible();
}

test("the palette switches workspace and leaves focus on it", async ({ page }) => {
  await ready(page);
  await page.keyboard.press("Control+k");
  const box = palette(page).getByRole("combobox", { name: "Command" });
  await expect(box).toBeFocused();
  await box.fill("trace");
  await page.keyboard.press("Enter");
  await expect(palette(page)).toHaveCount(0);
  await expect(nav(page, "Trace")).toHaveAttribute("aria-current", "page");
  await expect(nav(page, "Trace")).toBeFocused();
});

test("the palette opens a recorded run", async ({ page }) => {
  await ready(page);
  await expect(page.getByRole("combobox", { name: "Recorded runs" }).locator("option")).toHaveCount(5);
  await page.keyboard.press("Meta+k");
  await palette(page).getByRole("combobox", { name: "Command" }).fill("run-denied");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("combobox", { name: "Recorded runs" })).toHaveValue("run-denied");
});

test("arrows move through the palette, and Escape puts focus back where it was", async ({ page }) => {
  await ready(page);
  await nav(page, "Workflow").focus();
  await page.keyboard.press("Control+k");
  const options = palette(page).getByRole("option");
  await expect(options.first()).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("ArrowDown");
  await expect(options.nth(1)).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("ArrowUp");
  await expect(options.last()).toHaveAttribute("aria-selected", "true");
  // Tab stays inside the dialog.
  await page.keyboard.press("Tab");
  await expect(palette(page).locator(":focus")).toHaveCount(1);
  await page.keyboard.press("Escape");
  await expect(palette(page)).toHaveCount(0);
  await expect(nav(page, "Workflow")).toBeFocused();
});

test("Escape closes the shortcut list and returns focus to its button", async ({ page }) => {
  await ready(page);
  const button = page.getByRole("button", { name: "Shortcuts" });
  await button.click();
  const help = page.getByRole("region", { name: "Keyboard shortcuts" });
  await expect(help).toContainText("Command palette");
  await page.keyboard.press("Escape");
  await expect(help).toHaveCount(0);
  await expect(button).toBeFocused();
});
