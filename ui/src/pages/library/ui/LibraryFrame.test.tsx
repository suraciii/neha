import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import LibraryFrame from "./LibraryFrame";

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
});

describe("LibraryFrame", () => {
  it("renders the Plugins body in its one scroll column without a dialog shell", () => {
    const scrollRef = vi.fn();
    const view = render(() => (
      <LibraryFrame scrollRef={scrollRef}>
        <p>Body</p>
      </LibraryFrame>
    ));
    const frame = view.container.firstElementChild as HTMLElement | null;
    if (!frame) throw new Error("no library frame");
    expect(frame.getAttribute("role")).toBeNull();
    expect(frame.classList.contains("library-frame")).toBe(true);
    expect(view.queryByRole("heading")).toBeNull();
    const scroll = frame.firstElementChild as HTMLElement | null;
    expect(scroll?.classList.contains("library-scroll")).toBe(true);
    expect(scroll?.textContent).toContain("Body");
    expect(scrollRef).toHaveBeenCalled();
  });

  it("keeps its one scroll column out of a second dialog body", () => {
    const view = render(() => (
      <LibraryFrame>
        <p>Body</p>
      </LibraryFrame>
    ));
    expect(view.container.querySelector(".dialog__body")).toBeNull();
    const scrolls = view.container.querySelectorAll(".library-scroll");
    expect(scrolls).toHaveLength(1);
    expect(scrolls[0]?.textContent).toContain("Body");
  });

  it("shows an optional standalone header and marks the reading measure", () => {
    const view = render(() => (
      <LibraryFrame nested header={<h1>Plugins</h1>}>
        <p>Body</p>
      </LibraryFrame>
    ));
    const frame = view.container.firstElementChild as HTMLElement | null;
    if (!frame) throw new Error("no library frame");
    expect(frame.classList.contains("library-frame--read")).toBe(true);
    expect(view.getByRole("heading", { name: "Plugins" })).toBeTruthy();
  });
});
