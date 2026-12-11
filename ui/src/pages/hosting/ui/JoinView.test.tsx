import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import JoinView, { type JoinViewProps } from "./JoinView";

/** The props a join route needs before it renders its verification form. */
function joinProps(): JoinViewProps {
  const [email, setEmail] = createSignal("member@example.test");
  return {
    inviteToken: "invitation-token",
    inviteLogin: false,
    login: () => {},
    setEmail,
    account: null,
    config: { email_verification: true },
    busy: false,
    email: email(),
    displayName: "Member",
    password: "correct horse battery staple",
    inviteCode: "",
    inviteCodeSent: true,
    inviteQuota: 3,
    inviteQuotaTarget: null,
    inviteQuotaEnough: true,
    inviteQuotaFailed: false,
    sendingCode: null,
    setDisplayName: () => {},
    setPassword: () => {},
    setInviteCode: () => {},
    setCodeInput: () => {},
    updateInviteEmail: setEmail,
    sendInviteCode: async () => true,
    acceptInvitation: () => {},
    redeemInvitation: () => {},
    switchInviteMode: () => {},
  };
}

function renderJoin(written: { value: string }) {
  const props = joinProps();
  const [code, setCode] = createSignal("");
  const view = render(() => (
    <JoinView
      {...props}
      inviteCode={code()}
      setInviteCode={(value) => {
        written.value = value;
        setCode(value);
      }}
    />
  ));
  return view;
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("JoinView verification code", () => {
  it("keeps the invitation code to six digits", () => {
    const written = { value: "" };
    const view = renderJoin(written);
    const input = view.container.querySelector("#host-invite-code") as HTMLInputElement;
    expect(input).not.toBeNull();
    expect(input.maxLength).toBe(6);
    expect(input.getAttribute("pattern")).toBe("[0-9]{6}");

    flush(() => fireEvent.input(input, { target: { value: "1a2b3c4d5e6f7" } }));

    // The field itself strips and caps the edit, so a composition that stores
    // what it is given still shows six digits.
    expect(written.value).toBe("123456");
    expect(input.value).toBe("123456");
  });

  it("starts the resend cooldown only when sending succeeds", async () => {
    const sendInviteCode = vi.fn<() => Promise<boolean>>();
    sendInviteCode.mockResolvedValueOnce(false).mockResolvedValueOnce(true);
    const props = joinProps();
    const view = render(() => <JoinView {...props} sendInviteCode={sendInviteCode} />);

    const button = view.getByRole<HTMLButtonElement>("button", { name: "Resend code" });
    flush(() => fireEvent.click(button));
    await waitFor(() => expect(sendInviteCode).toHaveBeenCalledTimes(1));
    await Promise.resolve();
    flush();
    expect(button.disabled).toBe(false);
    expect(button.textContent).toBe("Resend code");

    flush(() => fireEvent.click(button));
    await waitFor(() => expect(sendInviteCode).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(button.disabled).toBe(true));
    expect(button.textContent).toMatch(/^Resend code \(\d+s\)$/);
  });
});
