import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AuthenticatorSetup, User } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import AccountAuthenticator from "./AccountAuthenticator";

const SECRET = "JBSWY3DPEHPK3PXP";
const SETUP: AuthenticatorSetup = {
  uri: `otpauth://totp/Neha:Ada?secret=${SECRET}&issuer=Neha&algorithm=SHA1&digits=6&period=30`,
  secret: SECRET,
  algorithm: "SHA1",
  digits: 6,
  period: 30,
};

function renderAuthenticator(options: { initialAuthenticator?: boolean } = {}) {
  const [users, setUsers] = createSignal<User[]>([
    {
      id: "u1",
      display_name: "Ada",
      role: "owner",
      authenticator: options.initialAuthenticator ?? false,
    },
  ]);
  const [error, setError] = createSignal<string | null>(null);
  const onStart = vi.fn(async () => SETUP);
  const onConfirm = vi.fn(async (code: string) => {
    if (code !== "123456") {
      setError("The code is not correct.");
      return false;
    }
    setError(null);
    setUsers([{ id: "u1", display_name: "Ada", role: "owner", authenticator: true }]);
    return true;
  });
  const onRemove = vi.fn(async (code: string) => {
    if (code !== "123456") {
      setError("The code is not correct.");
      return false;
    }
    setError(null);
    setUsers([{ id: "u1", display_name: "Ada", role: "owner", authenticator: false }]);
    return true;
  });

  const view = render(() => (
    <AccountAuthenticator
      userId="u1"
      users={users()}
      busy={false}
      error={error()}
      onStart={onStart}
      onConfirm={onConfirm}
      onRemove={onRemove}
    />
  ));
  return { view, onStart, onConfirm, onRemove };
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  Reflect.deleteProperty(navigator, "clipboard");
  vi.restoreAllMocks();
});

describe("AccountAuthenticator", () => {
  it("keeps its heading and shows loading until the directory resolves", async () => {
    const [users, setUsers] = createSignal<User[]>([]);
    const view = render(() => (
      <AccountAuthenticator
        userId="u1"
        users={users()}
        busy={false}
        error={null}
        onStart={async () => null}
        onConfirm={async () => true}
        onRemove={async () => true}
      />
    ));

    expect(view.getByText("Authenticator")).toBeTruthy();
    expect(view.getByText("Loading…")).toBeTruthy();
    expect(view.queryByRole("button", { name: "Add an Authenticator" })).toBeNull();

    setUsers([{ id: "u1", display_name: "Ada", role: "owner", authenticator: true }]);
    await waitFor(() => expect(view.getByRole("button", { name: "Remove" })).toBeTruthy());
    expect(view.queryByText("Loading…")).toBeNull();
  });

  it("adds an Authenticator with its one-time key and confirms the code", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const { view, onStart, onConfirm } = renderAuthenticator();
    const add = view.getByRole<HTMLButtonElement>("button", { name: "Add an Authenticator" });
    expect(add.classList.contains("btn--quiet")).toBe(true);
    expect(add.classList.contains("btn--primary")).toBe(false);
    expect(add.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-plus");

    flush(() => fireEvent.click(add));
    await waitFor(() =>
      expect(view.container.querySelector('svg[aria-label="Authenticator QR code"]')).toBeTruthy(),
    );
    expect(view.container.textContent).toContain(SECRET);
    const codeInput = view.container.querySelector<HTMLInputElement>(
      'input[name="authenticator_confirm_code"]',
    );
    if (!codeInput) throw new Error("expected authenticator confirm input");
    await waitFor(() => expect(document.activeElement).toBe(codeInput));

    flush(() => fireEvent.click(view.getByRole("button", { name: "Copy key" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Key copied" })).toBeTruthy());
    expect(writeText).toHaveBeenCalledWith(SECRET);

    flush(() => fireEvent.input(codeInput, { target: { value: "123456" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm" })));

    await waitFor(() => expect(view.getByRole("status").textContent).toBe("Authenticator is on"));
    const remove = view.getByRole<HTMLButtonElement>("button", { name: "Remove" });
    expect(view.getByRole("heading", { name: "Authenticator" })).toBeTruthy();
    expect(view.container.textContent).not.toContain("Authenticator —");
    expect(view.container.textContent).not.toContain(SECRET);
    expect(view.queryByRole("button", { name: "Key copied" })).toBeNull();
    expect(view.container.querySelector('input[name="authenticator_confirm_code"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(remove));
    expect(onStart).toHaveBeenCalledTimes(1);
    expect(onConfirm).toHaveBeenCalledWith("123456");
  });

  it("keeps the key selectable when copying is refused and clears it on Cancel", async () => {
    const writeText = vi.fn().mockRejectedValue(new Error("clipboard denied"));
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const { view } = renderAuthenticator();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add an Authenticator" })));
    await waitFor(() => expect(view.container.textContent).toContain(SECRET));

    flush(() => fireEvent.click(view.getByRole("button", { name: "Copy key" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "The key could not be copied. Select it and copy it yourself.",
      ),
    );
    expect(writeText).toHaveBeenCalledWith(SECRET);
    expect(view.container.textContent).toContain(SECRET);

    flush(() => fireEvent.click(view.getByRole("button", { name: "Cancel" })));
    expect(view.container.textContent).not.toContain(SECRET);
    expect(view.container.textContent).not.toContain("The key could not be copied");
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.getByRole("button", { name: "Add an Authenticator" }),
      ),
    );
  });

  it("keeps a refused confirmation focused in its form and clears it on Escape", async () => {
    const { view } = renderAuthenticator();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add an Authenticator" })));
    const input = await waitFor(() => {
      const found = view.container.querySelector<HTMLInputElement>(
        'input[name="authenticator_confirm_code"]',
      );
      if (!found) throw new Error("expected authenticator confirm input");
      return found;
    });
    flush(() => fireEvent.input(input, { target: { value: "000000" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm" })));

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toContain("The code is not correct."),
    );
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(view.container.textContent).toContain(SECRET);

    fireEvent.keyDown(input, { key: "Escape" });
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.getByRole("button", { name: "Add an Authenticator" }),
      ),
    );
    expect(view.container.textContent).not.toContain(SECRET);
  });

  it("removes an Authenticator only after a code", async () => {
    const { view, onRemove } = renderAuthenticator({ initialAuthenticator: true });
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove" })));
    const input = view.container.querySelector<HTMLInputElement>(
      'input[name="authenticator_remove_code"]',
    );
    if (!input) throw new Error("expected authenticator remove input");
    flush(() => fireEvent.input(input, { target: { value: "123456" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm" })));

    await waitFor(() => expect(view.getByRole("status").textContent).toBe("Authenticator is off"));
    expect(view.getByRole("heading", { name: "Authenticator" })).toBeTruthy();
    expect(view.container.textContent).not.toContain("Authenticator —");
    expect(view.container.querySelector('input[name="authenticator_remove_code"]')).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.getByRole("button", { name: "Add an Authenticator" }),
      ),
    );
    expect(onRemove).toHaveBeenCalledWith("123456");
  });
});
