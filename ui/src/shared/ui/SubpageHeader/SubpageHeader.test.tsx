import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import SubpageHeader from "./SubpageHeader";

afterEach(cleanup);

describe("SubpageHeader", () => {
  it("renders the title and no controls when the page has neither Back nor an action", () => {
    const view = render(() => <SubpageHeader title="Computer details" />);
    expect(view.getByRole("heading", { name: "Computer details" })).toBeTruthy();
    expect(view.queryByRole("button")).toBeNull();
    expect(view.container.querySelector(".subpage-head__action")).toBeNull();
  });

  it("names Back after the page it returns to and runs its handler", () => {
    const onBack = vi.fn();
    const view = render(() => (
      <SubpageHeader title="Computer details" onBack={onBack} backLabel="Back to Computers" />
    ));
    const back = view.getByRole("button", { name: "Back to Computers" });
    expect(back.classList.contains("page__back")).toBe(true);
    fireEvent.click(back);
    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it("carries one trailing action beside the title", () => {
    const onAction = vi.fn();
    const view = render(() => (
      <SubpageHeader
        title="Models"
        action={
          <button type="button" onClick={onAction}>
            Add Provider
          </button>
        }
      />
    ));
    expect(view.container.querySelectorAll(".subpage-head__action button")).toHaveLength(1);
    fireEvent.click(view.getByRole("button", { name: "Add Provider" }));
    expect(onAction).toHaveBeenCalledTimes(1);
  });
});
