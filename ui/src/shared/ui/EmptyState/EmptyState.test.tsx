import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";

import EmptyState from "./EmptyState";

afterEach(cleanup);

describe("EmptyState", () => {
  it("renders a sized icon above the title", () => {
    const view = render(() => (
      <EmptyState title="No items yet" description="Add the first one." icon="inbox" size="lg" />
    ));
    const root = view.container.querySelector<HTMLElement>(".empty-state");
    if (!root) throw new Error("no empty state");
    expect(root.className).toContain("empty-state--lg");
    const icon = root.querySelector<HTMLElement>(".empty-state__icon");
    if (!icon) throw new Error("no icon");
    expect(icon.getAttribute("aria-hidden")).toBe("true");
    expect(icon.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-inbox");
    expect(icon.querySelector(".icon")?.getAttribute("class")).toContain("icon--lg");
    // The icon comes before the title; the copy stays where it was.
    const title = root.querySelector(".empty-state__title");
    expect(icon.compareDocumentPosition(title as Node) & Node.DOCUMENT_POSITION_FOLLOWING).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    );
  });

  it("prefers a caller illustration and defaults to the medium size", () => {
    const view = render(() => (
      <EmptyState
        title="Nothing here"
        icon="inbox"
        illustration={<svg class="custom-art" aria-hidden="true" />}
      />
    ));
    const root = view.container.querySelector<HTMLElement>(".empty-state");
    if (!root) throw new Error("no empty state");
    expect(root.className).toBe("empty-state");
    expect(root.querySelector(".empty-state__illustration .custom-art")).toBeTruthy();
    expect(root.querySelector(".empty-state__icon")).toBeNull();
  });
});
