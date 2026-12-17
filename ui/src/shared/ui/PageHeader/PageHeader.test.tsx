import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import { declValue, findRules } from "@/test/cssAudit";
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
  });

  it("keeps the phone Back control square and on the touch floor", () => {
    const phone = findRules(".page__back", {
      path: "shared/ui/PageHeader/PageHeader.css",
      media: /max-width:\s*900px/,
    });
    expect(phone.length).toBeGreaterThan(0);
    const radius = phone.map((rule) => declValue(rule, "border-radius")).filter(Boolean);
    expect(radius).toEqual(["var(--r-sm)"]);
    expect(radius).not.toContain("50%");
    for (const rule of phone) {
      for (const prop of ["width", "height"]) {
        const value = declValue(rule, prop);
        if (value !== undefined) expect(value).toBe("var(--h-ctl-md)");
      }
    }
  });
});
