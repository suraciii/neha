import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";

import Badge from "./Badge";

afterEach(cleanup);

describe("Badge", () => {
  it("maps every tone to its modifier and keeps neutral bare", () => {
    const neutral = render(() => <Badge>Plain</Badge>);
    expect((neutral.container.firstElementChild as HTMLElement).className).toBe("badge");
    neutral.unmount();

    for (const tone of ["accent", "subtle", "success", "warning", "danger"] as const) {
      const view = render(() => <Badge tone={tone}>Tag</Badge>);
      expect((view.container.firstElementChild as HTMLElement).className).toContain(
        `badge--${tone}`,
      );
      view.unmount();
    }
  });

  it("renders a dot, an icon, a count, and children together", () => {
    const view = render(() => (
      <Badge tone="subtle" dot icon="inbox" count={3}>
        Inbox
      </Badge>
    ));
    const badge = view.container.firstElementChild as HTMLElement;
    expect(badge.querySelector(".badge__dot")?.getAttribute("aria-hidden")).toBe("true");
    expect(badge.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-inbox");
    expect(badge.querySelector(".badge__count")?.textContent).toBe("3");
    expect(badge.textContent).toContain("Inbox");
  });

  it("marks a note badge and names it for assistive technology", () => {
    const view = render(() => (
      <Badge note ariaLabel="Shared by Grace">
        Grace
      </Badge>
    ));
    const badge = view.container.firstElementChild as HTMLElement;
    expect(badge.getAttribute("role")).toBe("note");
    expect(badge.getAttribute("aria-label")).toBe("Shared by Grace");
  });
});
