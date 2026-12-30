import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import ControlRequestCard from "./ControlRequestCard";

interface CardOptions {
  localAssistance?: boolean;
  canControl?: boolean;
  accepted?: boolean;
  pending?: boolean;
  readOnly?: boolean;
  text?: string | null;
}

function card(options: CardOptions = {}) {
  const decide = vi.fn<(takeControl: boolean, localAssistance?: boolean) => void>();
  const view = render(() => (
    <ControlRequestCard
      botName="Scout"
      waitId="q1"
      text={options.text === undefined ? "Sign in to Notes, then tell me." : options.text}
      accepted={options.accepted ?? false}
      pending={options.pending ?? false}
      canControl={options.canControl ?? true}
      localAssistance={options.localAssistance}
      readOnly={options.readOnly}
      onDecide={decide}
    />
  ));
  return { ...view, decide };
}

beforeEach(() => flush(() => setLocale("en-US")));
afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("ControlRequestCard", () => {
  it("offers Local assistance without a Screen claim and hides screen-state notes", () => {
    const view = card({ localAssistance: true, canControl: false, accepted: true });
    expect(view.getByRole("heading", { name: "Scout · Needs your help" })).toBeTruthy();
    expect(view.getByText("Sign in to Notes, then tell me.")).toBeTruthy();
    expect(view.queryByText(/You accepted/)).toBeNull();
    expect(view.queryByText(/Use a remote client/)).toBeNull();

    fireEvent.click(view.getByRole("button", { name: "I've handled it, continue" }));
    expect(view.decide).toHaveBeenCalledWith(true, true);
    fireEvent.click(view.getByRole("button", { name: "Not now" }));
    expect(view.decide).toHaveBeenLastCalledWith(false);
  });

  it("keeps the Hosted takeover wording and answer shape", () => {
    const view = card({ canControl: true });
    expect(view.getByRole("heading", { name: "Scout · asks you to take control" })).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "Take control" }));
    expect(view.decide).toHaveBeenCalledWith(true, undefined);
    fireEvent.click(view.getByRole("button", { name: "Not now" }));
    expect(view.decide).toHaveBeenLastCalledWith(false);
  });

  it("disables pending answers and withholds Hosted control this client cannot claim", () => {
    const pending = card({ localAssistance: true, canControl: false, pending: true });
    for (const button of pending.getAllByRole<HTMLButtonElement>("button")) {
      expect(button.disabled).toBe(true);
    }

    const unavailable = card({ canControl: false });
    expect(
      unavailable.getByRole<HTMLButtonElement>("button", { name: "Take control" }).disabled,
    ).toBe(true);
    expect(unavailable.getByRole<HTMLButtonElement>("button", { name: "Not now" }).disabled).toBe(
      false,
    );
    expect(unavailable.getByRole("status").textContent).toContain("Use a remote client");
  });

  it("keeps retained Cards read-only and localizes the Local variant", () => {
    const readOnly = card({ localAssistance: true, canControl: false, readOnly: true });
    expect(readOnly.queryAllByRole("button")).toEqual([]);
    expect(readOnly.getByText("No longer available")).toBeTruthy();

    flush(() => setLocale("zh-CN"));
    const local = card({ localAssistance: true, canControl: false, text: null });
    expect(local.getByRole("heading", { name: "Scout · 需要你帮忙处理" })).toBeTruthy();
    expect(local.getByText("Bot 需要你帮忙处理这个应用。")).toBeTruthy();
    expect(local.getByRole("button", { name: "我已处理，继续" })).toBeTruthy();
    expect(local.getByRole("button", { name: "不用了" })).toBeTruthy();
  });
});
