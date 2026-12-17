import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import Button from "./Button";

afterEach(cleanup);

describe("Button", () => {
  it("switches between a button and a link as href and appearance change", () => {
    const [href, setHref] = createSignal<string | undefined>(undefined);
    const [variant, setVariant] = createSignal<"quiet" | "primary">("quiet");
    const onClick = vi.fn();
    const view = render(() => (
      <Button
        variant={variant()}
        href={href()}
        ariaLabel="Open settings"
        title="Settings"
        onClick={onClick}
      >
        Settings
      </Button>
    ));
    const root = () => view.container.firstElementChild as HTMLElement;

    expect(root().tagName).toBe("BUTTON");
    expect(root().getAttribute("type")).toBe("button");
    expect(root().getAttribute("aria-label")).toBe("Open settings");
    expect(root().className).toContain("btn--quiet");
    fireEvent.click(root());
    expect(onClick).toHaveBeenCalledTimes(1);

    setHref("/settings");
    flush();
    expect(root().tagName).toBe("A");
    expect(root().getAttribute("href")).toBe("/settings");
    expect(root().getAttribute("aria-label")).toBe("Open settings");
    expect(root().getAttribute("title")).toBe("Settings");

    setVariant("primary");
    flush();
    expect(root().className).toContain("btn--primary");
    expect(root().className).not.toContain("btn--quiet");

    setHref(undefined);
    flush();
    expect(root().tagName).toBe("BUTTON");
    expect(root().className).toContain("btn--primary");
  });
});
