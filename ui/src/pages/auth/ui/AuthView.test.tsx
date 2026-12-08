import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type Account, ApiError, api } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { declValue, findRules } from "@/test/cssAudit";
import AuthView from "./AuthView";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  setLocale("en-US");
  history.replaceState(null, "", "/");
});

describe("AuthView", () => {
  const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

  function answer(body: unknown, status = 200): Response {
    return new Response(JSON.stringify(body), {
      status,
      headers: { "content-type": "application/json" },
    });
  }

  async function passwordStep(onAuthed: (account: Account) => void = () => undefined) {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer({ mfa_required: true, challenge: "challenge-1" }));
    const view = render(() => <AuthView mode="login" secret="" onAuthed={onAuthed} />);
    const inputs = view.container.querySelectorAll("input");
    flush(() => fireEvent.input(inputs[0]!, { target: { value: "Ada" } }));
    flush(() => fireEvent.input(inputs[1]!, { target: { value: "correct horse battery" } }));
    flush(() => fireEvent.submit(view.container.querySelector("form")!));
    await waitFor(() =>
      expect(view.container.querySelector(".auth__card h2")?.textContent).toBe(
        "Enter the code from your Authenticator",
      ),
    );
    return { view, fetchSpy };
  }

  it("opens the code step when the password asks for an Authenticator", async () => {
    const { view, fetchSpy } = await passwordStep();
    expect(view.container.querySelector(".auth__hint")?.textContent).toBe(
      "Open your Authenticator app and enter the six-digit code.",
    );
    const input = view.container.querySelector<HTMLInputElement>('input[name="totp"]')!;
    expect(input.inputMode).toBe("numeric");
    expect(input.autocomplete).toBe("one-time-code");
    expect(input.maxLength).toBe(6);
    expect(view.container.querySelector('input[name="password"]')).toBeNull();
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/login",
      expect.objectContaining({
        credentials: "same-origin",
        body: JSON.stringify({ display_name: "Ada", password: "correct horse battery" }),
      }),
    );
    flush(() => fireEvent.click(buttonByText(view, "Back")));
    expect(view.container.querySelector(".auth__card h2")?.textContent).toBe("Sign in to Neha");
    expect(view.container.querySelector('input[name="password"]')).toBeTruthy();
  });

  it("signs in after the code, sending the challenge and six digits", async () => {
    const onAuthed = vi.fn();
    const fetchSecond = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer({ mfa_required: true, challenge: "challenge-1" }))
      .mockResolvedValueOnce(answer(account));
    const { view } = await passwordStep(onAuthed);
    flush(() =>
      fireEvent.input(view.container.querySelector('input[name="totp"]')!, {
        target: { value: "123456" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));
    await waitFor(() => expect(onAuthed).toHaveBeenCalledWith(account));
    expect(fetchSecond).toHaveBeenNthCalledWith(
      2,
      "/api/login",
      expect.objectContaining({
        credentials: "same-origin",
        body: JSON.stringify({ display_name: "Ada", challenge: "challenge-1", totp: "123456" }),
      }),
    );
  });

  it("keeps a pending device code in the address bar after sign-in", async () => {
    history.replaceState(null, "", "/device?code=ABCD-2345");
    vi.spyOn(api, "login").mockResolvedValue(account);
    const onAuthed = vi.fn();
    const view = render(() => (
      <AuthView mode="login" secret="" deviceCode="ABCD-2345" onAuthed={onAuthed} />
    ));
    const inputs = view.container.querySelectorAll("input");
    flush(() => fireEvent.input(inputs[0]!, { target: { value: "Ada" } }));
    flush(() => fireEvent.input(inputs[1]!, { target: { value: "correct horse battery" } }));
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() => expect(onAuthed).toHaveBeenCalledWith(account));
    expect(view.container.querySelector('[role="status"]')?.textContent).toBe(
      "Sign in to allow the terminal (code ABCD-2345)",
    );
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("?code=ABCD-2345");
  });

  it("keeps the device entry route after sign-in without a code", async () => {
    history.replaceState(null, "", "/device");
    vi.spyOn(api, "login").mockResolvedValue(account);
    const onAuthed = vi.fn();
    const view = render(() => (
      <AuthView mode="login" secret="" deviceCode={null} onAuthed={onAuthed} />
    ));
    const inputs = view.container.querySelectorAll("input");
    flush(() => fireEvent.input(inputs[0]!, { target: { value: "Ada" } }));
    flush(() => fireEvent.input(inputs[1]!, { target: { value: "correct horse battery" } }));
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() => expect(onAuthed).toHaveBeenCalledWith(account));
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("");
  });

  it.each(["/", "/invite#secret"])(
    "returns to the workspace after ordinary sign-in from %s",
    async (path) => {
      history.replaceState(null, "", path);
      const invited = path.startsWith("/invite");
      vi.spyOn(api, invited ? "join" : "login").mockResolvedValue(account);
      const onAuthed = vi.fn();
      const view = render(() => (
        <AuthView mode={invited ? "join" : "login"} secret="secret" onAuthed={onAuthed} />
      ));
      const inputs = view.container.querySelectorAll("input");
      flush(() => fireEvent.input(inputs[0]!, { target: { value: "Ada" } }));
      flush(() => fireEvent.input(inputs[1]!, { target: { value: "correct horse battery" } }));
      flush(() => fireEvent.submit(view.container.querySelector("form")!));

      await waitFor(() => expect(onAuthed).toHaveBeenCalledWith(account));
      expect(location.pathname).toBe("/");
      expect(location.search).toBe("");
      expect(location.hash).toBe("");
    },
  );

  it("keeps the code step open and shows an inline error for a wrong code", async () => {
    const { view, fetchSpy } = await passwordStep();
    fetchSpy.mockResolvedValueOnce(
      answer({ code: "unauthorized", message: "invalid credentials" }, 401),
    );
    flush(() =>
      fireEvent.input(view.container.querySelector('input[name="totp"]')!, {
        target: { value: "000000" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
        "The code is not correct. Try again.",
      ),
    );
    expect(view.container.querySelector('input[name="totp"]')).toBeTruthy();
  });

  it("returns to the password step with a note when the challenge is spent", async () => {
    const { view, fetchSpy } = await passwordStep();
    fetchSpy.mockResolvedValueOnce(
      answer({ code: "challenge_expired", message: "the sign-in challenge is not usable" }, 401),
    );
    flush(() =>
      fireEvent.input(view.container.querySelector('input[name="totp"]')!, {
        target: { value: "123456" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));
    await waitFor(() =>
      expect(view.container.querySelector(".auth__hint")?.textContent).toBe(
        "Use the account that already belongs to this Space.",
      ),
    );
    expect(view.container.querySelector(".auth__card")?.textContent).toContain(
      "The sign-in timed out. Enter your password again.",
    );
    expect(view.container.querySelector('input[name="totp"]')).toBeNull();
    expect(view.container.querySelector('input[name="password"]')).toBeTruthy();
  });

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

  it("keeps the entry head on one line and the card title centred by itself", () => {
    const view = render(() => <AuthView mode="login" secret="" onAuthed={() => undefined} />);
    const head = view.container.querySelector(".auth__head");
    // The head is the page's first element, so the phone's bar sits at the top
    // edge and every decoration follows it.
    expect(view.container.querySelector(".auth")?.firstElementChild).toBe(head);
    // The head is one row: Brand left, language switch right, and nothing that
    // shares the row with the card's title.
    expect(head?.querySelector(".brand__word")?.textContent).toBe("Neha");
    expect(head?.querySelector(".locale-switch")).toBeTruthy();
    expect([...(head?.children ?? [])]).toHaveLength(2);
    // The card title no longer shares its row with the language switch, so the
    // phone's centred title is centred on the card rather than shifted left.
    expect(view.container.querySelector(".auth__card-head .locale-switch")).toBeNull();
    const rule = findRules(".auth__head", { path: "pages/auth/ui/AuthView.css" })[0];
    if (!rule) throw new Error("no .auth__head rule");
    expect(declValue(rule, "display")).toBe("flex");
    expect(declValue(rule, "flex-wrap")).toBe("nowrap");
  });

  it("draws the Brand link without an underline", () => {
    const view = render(() => <AuthView mode="login" secret="" onAuthed={() => undefined} />);
    expect(
      view.container.querySelector<HTMLAnchorElement>(".auth__head a.brand")?.getAttribute("href"),
    ).toBe("/");
    const rule = findRules("a.brand", { path: "shared/styles/reset.css" })[0];
    if (!rule) throw new Error("no a.brand reset rule");
    expect(declValue(rule, "text-decoration")).toBe("none");
  });

  it("shows the password rule only where a password is being created", () => {
    const joined = render(() => (
      <AuthView mode="join" secret="secret" onAuthed={() => undefined} />
    ));
    expect(joined.container.querySelector(".auth__card")?.textContent).toContain(
      "At least 8 characters",
    );
    cleanup();

    const signingIn = render(() => <AuthView mode="login" secret="" onAuthed={() => undefined} />);
    expect(signingIn.container.querySelector(".auth__card")?.textContent).not.toContain(
      "At least 8 characters",
    );
  });

  it("says why a passkey cannot be used instead of leaving a disabled control", () => {
    const view = render(() => <AuthView mode="login" secret="" onAuthed={() => undefined} />);
    // A browser without the ceremony offers no passkey, and the page states the
    // reason rather than a greyed control that explains nothing.
    expect(view.container.querySelector(".locale-switch")).toBeTruthy();
    expect(view.container.textContent).toContain("This browser cannot use passkeys.");
    expect(view.container.querySelector(".auth__card .link-btn")).toBeNull();
  });

  it("keeps the sign-in mark and tagline in the DOM with hidden floating decoration", () => {
    const view = render(() => <AuthView mode="login" secret="" onAuthed={() => undefined} />);
    // The phone composition is the same page: a mark, the tagline, the form,
    // and the reference's Bot shapes as decoration.
    expect(view.container.querySelector(".auth__head .brand__word")?.textContent).toBe("Neha");
    expect(
      view.container.querySelector<HTMLAnchorElement>(".auth__head a.brand")?.getAttribute("href"),
    ).toBe("/");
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
    // The two bands sit inside the content column below the head, one before
    // the mark and one after the form, so no picture can rise above the entry
    // bar or cover the card's action.
    const auth = view.container.querySelector(".auth");
    const children = [...(auth?.children ?? [])];
    expect(children[0]).toBe(view.container.querySelector(".auth__head"));
    const mainElement = view.container.querySelector(".auth__main");
    expect(children[1]).toBe(mainElement);
    expect(children).toHaveLength(2);
    const parts = [...(mainElement?.children ?? [])];
    const top = parts.indexOf(view.container.querySelector(".auth__decor--top")!);
    const copy = parts.indexOf(view.container.querySelector(".auth__copy")!);
    const card = parts.indexOf(view.container.querySelector(".auth__card-wrap")!);
    const bottom = parts.indexOf(view.container.querySelector(".auth__decor--bottom")!);
    expect(top).toBeGreaterThanOrEqual(0);
    expect(top).toBeLessThan(copy);
    expect(bottom).toBeGreaterThan(card);
    expect(view.container.querySelector(".auth > .auth__decor")).toBeNull();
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
    // The explanation sits under the title row, not beside the locale switch.
    expect(missing.container.querySelector(".auth__card-head .auth__missing")).toBeNull();
    expect(missing.container.querySelector(".auth__missing")?.textContent).toContain(
      "Paste the complete link",
    );
  });
});

function buttonByText(view: ReturnType<typeof render>, text: string): HTMLButtonElement {
  const found = Array.from(view.container.querySelectorAll("button")).find(
    (known) => known.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button`);
  return found;
}
