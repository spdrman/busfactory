// Authoring a workflow in the designer, writing it, and opening it again. Starting a run from it
// waits for the controls of #312.
import type { Page } from "@playwright/test";
import { expect, test } from "./replay";

const designer = (page: Page) => page.getByRole("region", { name: "Workflow", exact: true });

test("a new workflow is named, edited, reviewed, written and reopened", async ({ page, host }) => {
  await page.goto("/");
  const flow = designer(page);
  const validation = flow.getByRole("region", { name: "Validation" });
  const review = flow.getByRole("button", { name: "Review changes" });
  await flow.getByRole("button", { name: "New", exact: true }).click();
  await expect(flow.getByText("Planned workflow.")).toBeVisible();
  // Each edit waits for Rust's verdict on it before the next.
  await expect(review).toBeEnabled();
  await flow.getByRole("textbox", { name: "Name" }).fill("e2e-review");
  await expect(review).toBeEnabled();
  await flow.getByRole("textbox", { name: "Prompt" }).fill("Review {{input}}");
  await expect(review).toBeEnabled();
  await flow.getByRole("button", { name: "Add step" }).click();
  await expect(flow.getByRole("list", { name: "Steps" }).getByRole("listitem")).toHaveCount(2);
  await expect(review).toBeEnabled();
  await expect(validation).toContainText("Valid");
  await review.click();
  await expect(flow.getByRole("region", { name: "Review changes" })).toContainText("Review {{input}}");
  expect(host.saved).toBe(false);
  await flow.getByRole("button", { name: "Write file" }).click();
  await expect(flow.getByRole("status").filter({ hasText: "Saved e2e-review." })).toBeVisible();
  expect(host.saved).toBe(true);

  await page.reload();
  const again = designer(page);
  const open = again.getByRole("combobox", { name: "Open" });
  await open.selectOption({ label: "e2e-review (project)" });
  await expect(again.getByRole("list", { name: "Steps" }).getByRole("listitem")).toHaveCount(2);
  await expect(again.getByRole("textbox", { name: "Prompt" })).toHaveValue("Review {{input}}");
});
