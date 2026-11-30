import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, api } from "@/shared/api/client";
import { setLocale } from "@/shared/i18n";
import AuthView from "./AuthView";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  setLocale("en-US");
});

describe("AuthView", () => {
  it("re-renders a sign-in error in the selected language", async () => {
    vi.spyOn(api, "login").mockRejectedValue(
      new ApiError(401, "unauthorized", "invalid credentials"),
    );
    setLocale("zh-CN");
    const view = render(() => <AuthView mode="login" secret="" onAuthed={() => undefined} />);
    const inputs = view.container.querySelectorAll("input");
    fireEvent.input(inputs[0]!, { target: { value: "Ada" } });
    fireEvent.input(inputs[1]!, { target: { value: "wrong password" } });
    fireEvent.submit(view.container.querySelector("form")!);

    await waitFor(() => {
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
        "显示名称或密码不正确。",
      );
    });

    flush(() => fireEvent.click(view.container.querySelector(".locale-switch")!));
    expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
      "The display name or password is not correct.",
    );
  });

  it("keeps the sign-in mark and tagline in the DOM with hidden floating decoration", () => {
    const view = render(() => <AuthView mode="login" secret="" onAuthed={() => undefined} />);
    // The phone composition is the same page: a mark, the tagline, the form,
    // and the reference's Bot shapes as decoration.
    expect(view.container.querySelector(".auth__intro .brand__word")?.textContent).toBe("Neha");
    expect(view.container.querySelector(".auth__copy h1")?.textContent).toBe(
      "Put work in the hands of a team you can see.",
    );
    const decor = view.container.querySelectorAll(".auth__decor");
    expect(decor).toHaveLength(2);
    for (const band of decor) {
      expect(band.getAttribute("aria-hidden")).toBe("true");
      expect(band.querySelectorAll(".bav")).toHaveLength(3);
      expect(band.querySelector("button")).toBeNull();
    }
    // The top band hangs above the mark and the bottom band drops below the
    // form: both sit outside the card, so no picture can cover its action.
    const auth = view.container.querySelector(".auth");
    const children = [...(auth?.children ?? [])];
    const top = children.indexOf(view.container.querySelector(".auth__decor--top")!);
    const intro = children.indexOf(view.container.querySelector(".auth__intro")!);
    const card = children.indexOf(view.container.querySelector(".auth__card-wrap")!);
    const bottom = children.indexOf(view.container.querySelector(".auth__decor--bottom")!);
    expect(top).toBeGreaterThanOrEqual(0);
    expect(top).toBeLessThan(intro);
    expect(bottom).toBeGreaterThan(card);
    // The form keeps one ink primary action, the pill the stylesheet draws.
    const primary = view.container.querySelector(".auth__card .btn--primary.btn--wide");
    expect(primary?.textContent).toBe("Sign in");
    expect(view.container.querySelector(".auth__card .input")).toBeTruthy();
  });

  it("keeps the join page's words and the missing-link state readable", () => {
    const joined = render(() => (
      <AuthView mode="join" secret="secret" onAuthed={() => undefined} />
    ));
    expect(joined.container.querySelector(".auth__card h2")?.textContent).toBe("Join this Space");
    expect(joined.container.querySelector(".auth__card .btn--wide")?.textContent).toBe(
      "Join Space",
    );
    cleanup();

    const missing = render(() => (
      <AuthView mode="missing-invite" secret="" onAuthed={() => undefined} />
    ));
    expect(missing.container.querySelector(".auth__card h2")?.textContent).toBe(
      "Open the whole invitation link",
    );
    expect(missing.container.querySelector(".auth form")).toBeNull();
    expect(missing.container.querySelector(".auth__card")?.textContent).toContain(
      "Paste the complete link",
    );
  });
});
