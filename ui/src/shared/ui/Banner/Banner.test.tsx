import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import Banner from "./Banner";

afterEach(cleanup);

function iconName(banner: Element): string | null {
  return banner.querySelector("use")?.getAttribute("href")?.replace("/sprite.svg#i-", "") ?? null;
}

describe("Banner", () => {
  it("gives info and warning their own icon and keeps the alert/status role", () => {
    const info = render(() => <Banner tone="info">Heads up</Banner>);
    const infoBanner = info.container.querySelector(".banner--info");
    if (!infoBanner) throw new Error("no info banner");
    expect(iconName(infoBanner)).toBe("info");
    expect(infoBanner.getAttribute("role")).toBe("status");

    const warning = render(() => <Banner tone="warning">Careful</Banner>);
    const warningBanner = warning.container.querySelector(".banner--warning");
    if (!warningBanner) throw new Error("no warning banner");
    expect(iconName(warningBanner)).toBe("alert");
    expect(warningBanner.getAttribute("role")).toBe("alert");

    const error = render(() => <Banner tone="error">Failed</Banner>);
    expect(iconName(error.container.querySelector(".banner--error") as Element)).toBe("alert");
    const success = render(() => <Banner tone="success">Saved</Banner>);
    expect(iconName(success.container.querySelector(".banner--success") as Element)).toBe("check");
  });

  it("renders a caller action beside the message text", () => {
    const onOpen = vi.fn();
    const view = render(() => (
      <Banner
        tone="warning"
        action={
          <button type="button" onClick={onOpen}>
            Review
          </button>
        }
      >
        A change waits for review.
      </Banner>
    ));
    const action = view.container.querySelector<HTMLElement>(".banner__action");
    if (!action) throw new Error("no banner action");
    const button = action.querySelector<HTMLButtonElement>("button");
    if (!button) throw new Error("no action button");
    expect(button.textContent).toBe("Review");
    fireEvent.click(button);
    expect(onOpen).toHaveBeenCalledTimes(1);
    expect(view.container.querySelector(".banner__text")?.textContent).toContain(
      "A change waits for review.",
    );
  });

  it("dismisses through a labelled control with a caller label or a localized fallback", () => {
    const onDismiss = vi.fn();
    const named = render(() => (
      <Banner tone="info" dismissLabel="Dismiss notice" onDismiss={onDismiss}>
        Notice
      </Banner>
    ));
    const namedButton = named.container.querySelector<HTMLButtonElement>(".banner__dismiss");
    if (!namedButton) throw new Error("no dismiss control");
    expect(namedButton.getAttribute("aria-label")).toBe("Dismiss notice");
    fireEvent.click(namedButton);
    expect(onDismiss).toHaveBeenCalledTimes(1);

    const fallback = render(() => (
      <Banner tone="info" onDismiss={onDismiss}>
        Notice
      </Banner>
    ));
    expect(fallback.container.querySelector(".banner__dismiss")?.getAttribute("aria-label")).toBe(
      "Close",
    );
  });

  it("without onDismiss there is no dismiss control", () => {
    const view = render(() => <Banner tone="info">Notice</Banner>);
    expect(view.container.querySelector(".banner__dismiss")).toBeNull();
  });
});
