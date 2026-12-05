import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import TerminalLoginSection from "./TerminalLoginSection";

beforeEach(() => setLocale("en-US"));

afterEach(cleanup);

describe("TerminalLoginSection", () => {
  it("shows the current Space command and opens the approval page in place", () => {
    const onEnter = vi.fn();
    const view = render(() => <TerminalLoginSection onEnter={onEnter} />);

    expect(view.container.querySelector("pre")?.textContent).toBe(
      `neha login --server ${location.origin} --device-code`,
    );
    expect(view.queryByRole("link", { name: "Enter a code" })).toBeNull();
    fireEvent.click(view.getByRole("button", { name: "Enter a code" }));
    expect(onEnter).toHaveBeenCalledOnce();
    expect(view.container.querySelector("form")).toBeNull();
    expect(view.container.querySelector('input[name="device_code"]')).toBeNull();
    expect(view.queryByRole("button", { name: "Approve sign-in" })).toBeNull();
  });
});
