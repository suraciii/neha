import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";

import Kbd from "./Kbd";

afterEach(cleanup);

describe("Kbd", () => {
  it("renders a semantic keyboard cap with an optional size and label", () => {
    const view = render(() => (
      <>
        <Kbd>/</Kbd>
        <Kbd size="sm" ariaLabel="Escape">
          Esc
        </Kbd>
      </>
    ));
    const caps = [...view.container.querySelectorAll<HTMLElement>("kbd")];
    expect(caps).toHaveLength(2);
    expect(caps[0]?.tagName).toBe("KBD");
    expect(caps[0]?.className).toBe("kbd");
    expect(caps[0]?.textContent).toBe("/");
    expect(caps[0]?.getAttribute("aria-label")).toBeNull();
    expect(caps[1]?.className).toBe("kbd kbd--sm");
    expect(caps[1]?.getAttribute("aria-label")).toBe("Escape");
    expect(caps[1]?.textContent).toBe("Esc");
  });
});
