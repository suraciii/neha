import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import VerificationCode from "./VerificationCode";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  Reflect.deleteProperty(navigator, "clipboard");
});

describe("VerificationCode", () => {
  it("shows the formatted code inside the caller's hook and copies it", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const view = render(() => (
      <VerificationCode
        class="terminal-approval__code"
        size="lg"
        code="ABCD-2345"
        copyLabel="Copy code"
        copiedLabel="Code copied"
        failedLabel="Copy failed"
      />
    ));

    const hook = view.container.querySelector(".terminal-approval__code");
    expect(hook?.textContent).toBe("ABCD-2345");
    expect(hook?.classList.contains("verification-code--lg")).toBe(true);
    expect(hook?.querySelector(".verification-code__value")?.className).toContain(
      "verification-code__value",
    );

    const copy = view.getByRole("button", { name: "Copy code" });
    fireEvent.click(copy);
    await waitFor(() => expect(copy.getAttribute("aria-label")).toBe("Code copied"));
    expect(writeText).toHaveBeenCalledWith("ABCD-2345");
  });
});
