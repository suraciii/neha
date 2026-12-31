import { render } from "@solidjs/testing-library";
import { describe, expect, it } from "vitest";
import Spinner from "./Spinner";

describe("Spinner", () => {
  it("pauses its ring without announcing when live work is uncertain", () => {
    const { container } = render(() => <Spinner paused />);
    const root = container.firstElementChild as HTMLElement;
    expect(root.className.split(" ")).toContain("spinner--paused");
    expect(root.getAttribute("aria-hidden")).toBe("true");
  });
});
