import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import TerminalLoginSection from "./TerminalLoginSection";

beforeEach(() => setLocale("en-US"));

afterEach(cleanup);

describe("TerminalLoginSection", () => {
  it("keeps the command behind one press and opens the approval page in place", () => {
    const onEnter = vi.fn();
    const view = render(() => <TerminalLoginSection onEnter={onEnter} />);

    // The row is the way in; the shell text is setup the User asks for.
    expect(view.container.querySelector("pre")).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Show sign-in command" })));
    expect(view.container.querySelector("pre")?.textContent).toBe(
      `neha login --server ${location.origin} --device-code`,
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Hide sign-in command" })));
    expect(view.container.querySelector("pre")).toBeNull();

    expect(view.queryByRole("link", { name: "Enter a code" })).toBeNull();
    fireEvent.click(view.getByRole("button", { name: "Enter a code" }));
    expect(onEnter).toHaveBeenCalledOnce();
    expect(view.container.querySelector("form")).toBeNull();
    expect(view.container.querySelector('input[name="device_code"]')).toBeNull();
    expect(view.queryByRole("button", { name: "Approve sign-in" })).toBeNull();
  });
});
