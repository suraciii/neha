import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";

import { declValue, findRules } from "@/test/cssAudit";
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

  it("keeps warning in the neutral attention ink rather than danger", () => {
    const [warning] = findRules(".badge--warning", { path: "shared/ui/Badge/Badge.css" });
    if (!warning) throw new Error("no warning rule");
    expect(declValue(warning, "color")).toBe("var(--attention)");
    expect(declValue(warning, "background")).toBe("var(--attention-soft)");
    expect(declValue(warning, "border-color")).toBe("var(--attention-line)");
  });
});
