import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WaitJumpButton, type WaitJumpSummary, waitJumpIcon, waitJumpLabel } from "./WaitJump";

afterEach(cleanup);

const summary = (kind: WaitJumpSummary["kind"], total = 1, offscreen = total): WaitJumpSummary => ({
  kind,
  total,
  offscreen,
});

describe("WaitJumpButton", () => {
  it.each([
    ["approval", "Approval needed", "shield"],
    ["question", "Question for you", "message"],
    ["credential", "Credential needed", "key"],
    ["control_request", "Take control requested", "monitor"],
  ] as const)(
    "names one off-screen %s with its semantic icon name and bar chevron",
    (kind, label, icon) => {
      expect(waitJumpLabel(summary(kind))).toBe(label);
      expect(waitJumpIcon(summary(kind))).toBe(icon);
      const onJump = vi.fn();
      const view = render(() => <WaitJumpButton summary={summary(kind)} onJump={onJump} />);
      const button = view.getByRole("button", { name: "1 more pending" });
      expect(button.getAttribute("aria-label")).toBeNull();
      expect(button.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-chevron-right");
      expect(button.getAttribute("title")).toBeNull();
      fireEvent.click(button);
      expect(onJump).toHaveBeenCalledTimes(1);
    },
  );

  it("names all-off-screen and partial counts with the shared chevron", () => {
    expect(waitJumpLabel(summary("approval", 3, 3))).toBe("3 pending");
    expect(waitJumpLabel(summary("approval", 2, 1))).toBe("1 more pending");
    expect(waitJumpIcon(summary("approval", 3, 3))).toBe("inbox");
    const view = render(() => (
      <WaitJumpButton summary={summary("approval", 2, 1)} onJump={() => {}} />
    ));
    const button = view.getByRole("button", { name: "1 more pending" });
    expect(button.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-chevron-right");
    expect(button.textContent).not.toContain("View");
  });

  it("keeps the compact private-Chat action in its accessible name and hover tip", () => {
    const view = render(() => (
      <WaitJumpButton summary={summary("credential")} compact onJump={() => {}} />
    ));
    const button = view.getByRole("button", { name: "Credential needed" });
    expect(button.getAttribute("aria-label")).toBe("Credential needed");
    expect(button.getAttribute("title")).toBeNull();
    expect(button.textContent).toBe("Credential needed");
    expect(button.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-key");
    fireEvent.focus(button);
    flush();
    expect(document.querySelector('[role="tooltip"]')?.textContent).toBe("Credential needed");
  });

  it("renders the phone bar as one frameless link with the remaining count", () => {
    const view = render(() => (
      <WaitJumpButton summary={summary("approval")} bar onJump={() => {}} />
    ));
    const button = view.getByRole("button", { name: "1 more pending" });
    expect(button.textContent).toContain("1 more pending");
    expect(button.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-chevron-right");
    expect(button.querySelectorAll("button")).toHaveLength(0);
  });
});
