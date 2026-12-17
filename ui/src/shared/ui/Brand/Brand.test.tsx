import { cleanup, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import Brand from "./Brand";

afterEach(cleanup);

describe("Brand", () => {
  it("updates its link, mark, wordmark, and compact class as props change", () => {
    const [href, setHref] = createSignal<string | undefined>(undefined);
    const [compact, setCompact] = createSignal(false);
    const [wordmarkOnly, setWordmarkOnly] = createSignal(false);
    const view = render(() => (
      <Brand href={href()} compact={compact()} wordmarkOnly={wordmarkOnly()} />
    ));
    const root = () => view.container.firstElementChild as HTMLElement;

    expect(root().tagName).toBe("SPAN");
    expect(root().getAttribute("role")).toBe("img");
    expect(root().getAttribute("aria-label")).toBe("Neha");
    expect(root().className).toBe("brand ");
    expect(root().querySelector(".brand__mark")).toBeTruthy();
    expect(root().querySelector(".brand__word")).toBeTruthy();

    setHref("/");
    setCompact(true);
    setWordmarkOnly(true);
    flush();
    expect(root().tagName).toBe("A");
    expect(root().getAttribute("href")).toBe("/");
    expect(root().getAttribute("aria-label")).toBe("Neha");
    expect(root().className).toBe("brand brand--compact");
    expect(root().querySelector(".brand__mark")).toBeNull();
    expect(root().querySelector(".brand__word")).toBeNull();

    setWordmarkOnly(false);
    flush();
    expect(root().querySelector(".brand__mark")).toBeTruthy();
    expect(root().querySelector(".brand__word")).toBeNull();

    setHref(undefined);
    flush();
    expect(root().tagName).toBe("SPAN");
    expect(root().getAttribute("role")).toBe("img");
  });
});
