import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { setLocale } from "@/shared/i18n";
import TerminalLoginSection from "./TerminalLoginSection";

beforeEach(() => setLocale("en-US"));

afterEach(cleanup);

describe("TerminalLoginSection", () => {
  it("shows the current Space command and a quiet action to the approval page", () => {
    const view = render(() => <TerminalLoginSection />);

    expect(view.container.querySelector("pre")?.textContent).toBe(
      `neha login --server ${location.origin} --device-code`,
    );
    expect(view.getByRole("link", { name: "Enter a code" }).getAttribute("href")).toBe("/device");
    expect(view.container.querySelector("form")).toBeNull();
    expect(view.container.querySelector('input[name="device_code"]')).toBeNull();
    expect(view.queryByRole("button", { name: "Approve sign-in" })).toBeNull();
  });
});
