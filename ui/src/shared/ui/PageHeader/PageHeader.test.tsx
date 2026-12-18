import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import PageHeader from "./PageHeader";

afterEach(cleanup);

describe("PageHeader", () => {
  it("labels the Back control with the shared default and lets a caller override it", () => {
    const onBack = vi.fn();
    const view = render(() => <PageHeader title="Details" onBack={onBack} />);
    const back = view.container.querySelector<HTMLButtonElement>(".page__back");
    if (!back) throw new Error("no back control");
    expect(back.getAttribute("aria-label")).toBe("Back");
    fireEvent.click(back);
    expect(onBack).toHaveBeenCalledTimes(1);

    const named = render(() => (
      <PageHeader title="Details" backLabel="Back to settings" onBack={onBack} />
    ));
    expect(named.container.querySelector(".page__back")?.getAttribute("aria-label")).toBe(
      "Back to settings",
    );

    // An empty label is not a name: the shared default takes over.
    const blank = render(() => <PageHeader title="Details" backLabel="" onBack={onBack} />);
    expect(blank.container.querySelector(".page__back")?.getAttribute("aria-label")).toBe("Back");
  });
});
