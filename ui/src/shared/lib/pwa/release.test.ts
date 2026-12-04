import { afterEach, describe, expect, it } from "vitest";
import { pageRelease } from "./release";

afterEach(() => {
  document.querySelector('meta[name="neha-build"]')?.remove();
});

describe("the page's release", () => {
  it("reads the build the entry point was stamped with", () => {
    document.head.insertAdjacentHTML(
      "beforeend",
      '<meta name="neha-build" content=" 0.1.0+abc123 " />',
    );
    expect(pageRelease()).toBe("0.1.0+abc123");
  });

  it("answers none when the page carries no stamp", () => {
    expect(pageRelease()).toBeNull();
  });
});
