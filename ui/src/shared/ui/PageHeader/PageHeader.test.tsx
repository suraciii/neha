// The page head gives its contents one measurable inner column; the wide
// measure is the list / master-detail step, not a dead class. Its Back is the
// shared 32px square at rest (the phone stylesheet turns it into the floating
// 44px circle), never the desktop icon circle.
import { render } from "@solidjs/testing-library";
import { describe, expect, it } from "vitest";

import PageHeader from "./PageHeader";

function header(measure?: "read" | "wide") {
  const view = render(() => (
    <PageHeader title="Page" backLabel="Back" onBack={() => undefined} measure={measure}>
      <span>Meta</span>
    </PageHeader>
  ));
  return view;
}

describe("PageHeader", () => {
  it("wraps its contents in the measurable inner column", () => {
    const view = header();
    const inner = view.container.querySelector(".page__head-inner");
    expect(inner).not.toBeNull();
    expect(inner?.querySelector("h1")?.textContent).toBe("Page");
    expect(inner?.querySelector(".page__head-inner--wide")).toBeNull();
  });

  it("switches the inner column to the wide measure", () => {
    const view = header("wide");
    expect(view.container.querySelector(".page__head-inner--wide")).not.toBeNull();
  });

  it("keeps the Back a square IconButton with its accessible name", () => {
    const view = header();
    const back = view.container.querySelector<HTMLButtonElement>("button.page__back");
    expect(back).not.toBeNull();
    expect(back?.classList.contains("icon-btn")).toBe(true);
    expect(back?.classList.contains("icon-btn--circle")).toBe(false);
    expect(back?.getAttribute("aria-label")).toBe("Back");
  });
});
