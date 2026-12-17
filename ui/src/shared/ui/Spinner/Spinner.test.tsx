import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";

import LoadingState from "./LoadingState";
import Spinner from "./Spinner";

afterEach(cleanup);

describe("Spinner", () => {
  it("hides a decorative spinner and turns a labelled one into a status", () => {
    const view = render(() => (
      <>
        <Spinner />
        <Spinner size="sm" />
        <Spinner size="lg" class="custom" />
        <Spinner label="Loading messages" />
      </>
    ));
    const spinners = [...view.container.querySelectorAll<HTMLElement>(".spinner")];
    expect(spinners[0]?.getAttribute("aria-hidden")).toBe("true");
    expect(spinners[0]?.getAttribute("role")).toBeNull();
    expect(spinners[0]?.className).toContain("spinner--md");
    expect(spinners[1]?.className).toContain("spinner--sm");
    expect(spinners[2]?.className).toContain("spinner--lg");
    expect(spinners[2]?.className).toContain("custom");
    expect(spinners[0]?.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true");

    const labelled = spinners[3];
    expect(labelled?.getAttribute("aria-hidden")).toBeNull();
    expect(labelled?.getAttribute("role")).toBe("status");
    expect(labelled?.textContent).toBe("Loading messages");
  });

  it("stops the ring under prefers-reduced-motion", () => {
    const css = readFileSync(resolve(process.cwd(), "src/shared/ui/Spinner/Spinner.css"), "utf8");
    expect(css).toMatch(
      /@media \(prefers-reduced-motion: reduce\)\s*\{\s*\.spinner__ring\s*\{\s*animation:\s*none;/,
    );
  });
});

describe("LoadingState", () => {
  it("pairs the decorative spinner with visible, announced text", () => {
    const view = render(() => <LoadingState label="Loading messages" />);
    const status = view.getByRole("status");
    expect(status.textContent).toContain("Loading messages");
    expect(status.querySelector(".spinner")?.getAttribute("aria-hidden")).toBe("true");
    expect(status.querySelector(".loading-state__label")?.textContent).toBe("Loading messages");
  });
});
