import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it } from "vitest";
import ConsoleApp from "./ConsoleApp";
import {
  buttonByText,
  consoleAccountOf,
  consoleCapabilitiesOf,
  consoleSpaceOf,
  inputBySelector,
  mockHostApi,
  mockLocationAssign,
  receivedInvitationOf,
  required,
  setupConsoleTestEnv,
  type TestAccount,
  type TestAdminSpace,
} from "./ConsoleApp.testkit";

setupConsoleTestEnv();

describe("ConsoleApp invitations", () => {
  const account: TestAccount = consoleAccountOf({ is_operator: true });

  it("keeps a sufficient invitation valid without an Accept action", async () => {
    window.history.replaceState(null, "", "/invite#token-123");
    mockHostApi({ account: { ...account, space_quota: 7 }, invitations: { quota: 5 } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.baseElement.textContent).toContain("Space quota: 7 to 7"));
    expect(view.baseElement.textContent).toContain(
      "Your quota is already high enough. This invitation is still valid.",
    );
    expect(buttonByText(view.baseElement, "Accept invitation")).toBeUndefined();
  });

  it("reports when the acceptance response did not consume the invitation", async () => {
    window.history.replaceState(null, "", "/invite#token-123");
    mockHostApi({ account, invitations: { quota: 5, consumed: false } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(buttonByText(view.baseElement, "Accept invitation")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(view.baseElement, "Accept invitation"),
          "the Accept action is missing",
        ),
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain(
        "Your quota is already high enough. The invitation was not consumed.",
      ),
    );
  });

  it("sends an invitation code and redeems with it when email verification is required", async () => {
    window.history.replaceState(null, "", "/invite#invite-secret");
    const fetchSpy = mockHostApi({
      account: null,
      invitations: {
        redeemAccount: account,
        quota: 2,
        emailVerification: true,
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(buttonByText(view.baseElement, "Send code")).toBeTruthy());
    const form = required(view.baseElement.querySelector("form"), "the invitation form is missing");
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: "member@example.test" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="name"]'), {
        target: { value: "Member" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="new-password"]'), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Send code"), "the Send code action is missing"),
      ),
    );

    await waitFor(() =>
      expect(inputBySelector(view.baseElement, 'input[autocomplete="one-time-code"]')).toBeTruthy(),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/verify",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ token: "invite-secret", email: "member@example.test" }),
      }),
    );
    expect(view.baseElement.textContent).toContain("Code sent to member@example.test");

    flush(() =>
      fireEvent.input(inputBySelector(view.baseElement, 'input[autocomplete="one-time-code"]'), {
        target: { value: "654321" },
      }),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(view.baseElement.textContent).toContain("Your Account is ready."));
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/redeem",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          token: "invite-secret",
          email: "member@example.test",
          display_name: "Member",
          password: "correct horse battery",
          code: "654321",
        }),
      }),
    );
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain("invite-secret");
      expect(String(url)).not.toContain("654321");
    }
    expect(window.location.pathname).toBe("/console/spaces");
    expect(window.location.hash).toBe("");
  });

  it("redeems without a code when email verification is off", async () => {
    window.history.replaceState(null, "", "/invite#invite-secret");
    const fetchSpy = mockHostApi({
      account: null,
      invitations: {
        redeemAccount: account,
        quota: 2,
        emailVerification: false,
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(buttonByText(view.baseElement, "Create account")).toBeTruthy());
    expect(buttonByText(view.baseElement, "Send code")).toBeUndefined();
    const form = required(view.baseElement.querySelector("form"), "the invitation form is missing");
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: "member@example.test" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="name"]'), {
        target: { value: "Member" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="new-password"]'), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(view.baseElement.textContent).toContain("Your Account is ready."));
    expect(view.baseElement.querySelector('input[autocomplete="one-time-code"]')).toBeNull();
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/redeem",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          token: "invite-secret",
          email: "member@example.test",
          display_name: "Member",
          password: "correct horse battery",
        }),
      }),
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/invitations/verify"),
    ).toBe(false);
  });
});

describe("ConsoleApp Invitations link joining", () => {
  const account: TestAccount = consoleAccountOf({ id: "owner-join" });
  const space: TestAdminSpace = consoleSpaceOf({
    id: "space-join",
    owner_account_id: account.id,
    owner_email: account.email,
  });

  function goInvitations() {
    history.replaceState({}, "", "/console/invitations");
  }

  function invitationField(view: ReturnType<typeof render>): HTMLInputElement {
    const field = view.baseElement.querySelector<HTMLInputElement>(
      'section[aria-labelledby="console-invitation-link-title"] input',
    );
    return required(field, "the invitation link field is missing");
  }

  function submitInvitation(view: ReturnType<typeof render>, value: string) {
    const field = invitationField(view);
    flush(() => fireEvent.input(field, { target: { value } }));
    const form = required(field.closest("form"), "the Invitations form is missing");
    flush(() => fireEvent.submit(form));
  }

  it("opens this deployment's Space invitation in place", async () => {
    goInvitations();
    const fetchSpy = mockHostApi({
      account,
      spaces: { items: [space] },
      invitations: { quota: 1 },
    });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Invitations" })).toBeTruthy());

    submitInvitation(view, "/space-invite#secret");

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Join this Space" })).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/space-invite");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/space-invitations/lookup",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ token: "secret" }) }),
    );
    // The route is a state of this page: the deployment was not read again.
    expect(fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config")).toHaveLength(
      1,
    );
  });

  it("opens an Account invitation for the signed-in Account in place", async () => {
    goInvitations();
    const fetchSpy = mockHostApi({ account, invitations: { quota: 3 } });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Invitations" })).toBeTruthy());

    submitInvitation(view, "http://localhost:3000/invite#account-secret");

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Accept your invitation" })).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/invite");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/lookup",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ token: "account-secret" }),
      }),
    );
  });

  it("refuses a link from another origin on Invitations", async () => {
    goInvitations();
    const fetchSpy = mockHostApi({
      account,
      spaces: { items: [space] },
      invitations: { quota: 1 },
    });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Invitations" })).toBeTruthy());

    submitInvitation(view, "https://evil.example/space-invite#secret");

    expect(window.location.pathname).toBe("/console/invitations");
    expect(view.baseElement.textContent).toContain(
      "That is not an invitation link from localhost:3000.",
    );
    expect(invitationField(view).getAttribute("aria-invalid")).toBe("true");
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/space-invitations/lookup"),
    ).toBe(false);
  });
});

describe("ConsoleApp received invitations", () => {
  const account: TestAccount = consoleAccountOf();

  function invitationRow(view: ReturnType<typeof render>, name: string): HTMLElement {
    const row = [...view.baseElement.querySelectorAll<HTMLElement>("li.host__invitation")].find(
      (entry) => entry.textContent?.includes(name),
    );
    if (!row) throw new Error(`no received invitation from ${name}`);
    return row;
  }

  it("lists received invitations and accepts one into its Space", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account,
      auth: {
        consoleCapabilities: consoleCapabilitiesOf({
          invitations: { received: true, can_join_by_link: false, pending_count: 2 },
        }),
      },
      invitations: {
        quota: 0,
        received: [
          receivedInvitationOf(),
          receivedInvitationOf({
            id: "inv-2",
            space_id: "space-home",
            space_name: "Home",
            space_address: "home",
            inviter: "Grace",
          }),
        ],
        receivedAcceptUrl: "https://work.example.test/__auth?code=handoff-code",
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Received invitations" })).toBeTruthy(),
    );
    await waitFor(() => expect(view.getByText("Home")).toBeTruthy());
    expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("2");
    expect(view.baseElement.textContent).toContain("From Ada · Member · Expires");
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/space-invitations/received"),
    ).toBe(true);

    const accept = required(
      buttonByText(invitationRow(view, "Work"), "Accept"),
      "the Accept action is missing",
    );
    flush(() => fireEvent.click(accept));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("https://work.example.test/__auth?code=handoff-code"),
    );
    await waitFor(() => expect(view.queryByText("Work")).toBeNull());
    expect(view.getByText("Home")).toBeTruthy();
    await waitFor(() =>
      expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("1"),
    );
    expect(view.getByRole("link", { name: /^Invitations/ }).textContent).not.toContain("2");
  });

  it("retries a received invitation acceptance with a chosen display name after name_taken", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account,
      auth: {
        consoleCapabilities: consoleCapabilitiesOf({
          invitations: { received: true, can_join_by_link: false, pending_count: 1 },
        }),
      },
      invitations: {
        quota: 0,
        received: [receivedInvitationOf()],
        receivedAcceptNameTaken: true,
        receivedAcceptUrl: "https://work.example.test/__auth?code=handoff-code",
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(invitationRow(view, "Work"), "Accept"),
          "the Accept action is missing",
        ),
      ),
    );

    const nameInput = await waitFor(() => view.getByLabelText("Display name in this Space"));
    expect(view.getByText("Choose another display name")).toBeTruthy();
    expect(assign).not.toHaveBeenCalled();

    flush(() => fireEvent.input(nameInput, { target: { value: "Ada H" } }));
    flush(() => fireEvent.submit(nameInput.closest("form") as HTMLFormElement));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("https://work.example.test/__auth?code=handoff-code"),
    );
    await waitFor(() => expect(view.queryByText("Work")).toBeNull());
    await waitFor(() =>
      expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toBe("Invitations"),
    );
    const acceptCalls = fetchSpy.mock.calls.filter(
      ([url, init]) =>
        String(url) === "/api/host/space-invitations/received/inv-1/accept" &&
        init?.method === "POST",
    );
    expect(acceptCalls).toHaveLength(2);
    expect(acceptCalls[0]?.[1]?.body).toBeUndefined();
    expect(JSON.parse(String(acceptCalls[1]?.[1]?.body))).toEqual({ display_name: "Ada H" });
  });

  it("declines a received invitation and updates the nav count", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account,
      auth: {
        consoleCapabilities: consoleCapabilitiesOf({
          invitations: { received: true, can_join_by_link: false, pending_count: 1 },
        }),
      },
      invitations: {
        quota: 0,
        received: [receivedInvitationOf()],
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());
    const decline = required(
      buttonByText(invitationRow(view, "Work"), "Decline"),
      "the Decline action is missing",
    );
    flush(() => fireEvent.click(decline));

    await waitFor(() => expect(view.queryByText("Work")).toBeNull());
    expect(view.getByText(/No invitations yet/)).toBeTruthy();
    await waitFor(() =>
      expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toBe("Invitations"),
    );
    expect(assign).not.toHaveBeenCalled();
    expect(
      fetchSpy.mock.calls.some(
        ([url, init]) =>
          String(url) === "/api/host/space-invitations/received/inv-1/decline" &&
          init?.method === "POST",
      ),
    ).toBe(true);
  });

  it("asks an unverified Account to verify its email instead of showing an empty inbox", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    const fetchSpy = mockHostApi({
      account: { ...account, email_verified: false },
      auth: {
        emailVerification: true,
        consoleCapabilities: consoleCapabilitiesOf({
          invitations: { received: true, can_join_by_link: false, pending_count: 0 },
        }),
      },
      invitations: {
        quota: 0,
        receivedStatus: 403,
        receivedCode: "email_unverified",
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Received invitations" })).toBeTruthy(),
    );
    const link = await waitFor(() =>
      view.getByRole("link", { name: "Verify email in Account & security" }),
    );
    expect(link.getAttribute("href")).toBe("/console/account");
    expect(view.baseElement.textContent).toContain(
      "Verify your email address before accepting Space invitations.",
    );
    expect(view.queryByText(/No invitations yet/)).toBeNull();
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/space-invitations/received"),
    ).toBe(true);

    // The link moves to Account & security inside the Console instead of
    // loading the Console again.
    flush(() => fireEvent.click(link));
    await waitFor(() => expect(window.location.pathname).toBe("/console/account"));
    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Account & security" })).toBeTruthy(),
    );
  });

  it("guides an unverified Account in a no-mail OAuth deployment from Invitations to external verification and back to unlocked invitations", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    let verified = false;
    const github = { id: "github", kind: "github", display_name: "GitHub" };
    const received = receivedInvitationOf({
      id: "inv-team",
      space_id: "space-team",
      space_name: "Team",
      space_address: "team",
      inviter: "Ada",
    });
    const json = (body: unknown) =>
      new Response(JSON.stringify(body), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    mockHostApi({
      account: { ...account, email_verified: false },
      auth: {
        emailVerification: false,
        externalProviders: [github],
        consoleCapabilities: consoleCapabilitiesOf({
          invitations: { received: true, can_join_by_link: true, pending_count: 0 },
        }),
      },
      invitations: {
        quota: 0,
        receivedStatus: 403,
        receivedCode: "email_unverified",
      },
      routes: [
        ({ path, method, state }) => {
          if (path === "/api/host/config" && verified) {
            state.account = { ...account, email_verified: true };
            return json({
              initialized: true,
              ux_mode: "multi",
              address_mode: "subdomain",
              deployment_mode: "standalone",
              require_email: true,
              email_delivery: false,
              email_otp_enabled: false,
              direct_invitations: true,
              registration_mode: "invite_only",
              default_space_quota: 1,
              initial_credit_enabled: false,
              passkey_enabled: true,
              default_space_id: null,
              root_origin: "http://localhost:3000",
              domain: "example.test",
              password_login: true,
              external_providers: [github],
              console: consoleCapabilitiesOf({
                invitations: { received: true, can_join_by_link: true, pending_count: 1 },
              }),
              account: state.account,
            });
          }
          if (path === "/api/host/me") {
            return json({
              ...account,
              email_verified: verified,
              has_authenticator: false,
              has_password: true,
              has_passkey: false,
            });
          }
          if (path === "/api/host/identities") {
            return json({
              identities: verified
                ? [
                    {
                      id: "id-gh",
                      provider_id: "github",
                      kind: "github",
                      display_name: "GitHub",
                      email: account.email,
                      created_at: 1,
                    },
                  ]
                : [],
            });
          }
          if (path === "/api/host/identities/link/complete" && method === "POST") {
            verified = true;
            return json({ provider_id: "github", verified_email: true });
          }
          if (path === "/api/host/space-invitations/received" && verified) {
            return json({ invitations: [received] });
          }
          return undefined;
        },
      ],
    });

    const view = render(() => <ConsoleApp />);
    const link = await waitFor(() => view.getByRole("link", { name: "Open Account & security" }));
    flush(() => fireEvent.click(link));
    await waitFor(() => expect(window.location.pathname).toBe("/console/account"));
    expect(await view.findByRole("button", { name: "Link GitHub to verify" })).toBeTruthy();

    // Simulate returning from the OAuth callback with a pending link token.
    cleanup();
    window.history.replaceState(null, "", `/console/account?oauth_pending=${"a".repeat(43)}`);
    const returned = render(() => <ConsoleApp />);
    expect(await returned.findByText("Linked GitHub and verified your email.")).toBeTruthy();
    const viewInvitations = await returned.findByRole("button", { name: "View invitations" });
    flush(() => fireEvent.click(viewInvitations));
    await waitFor(() => expect(window.location.pathname).toBe("/console/invitations"));
    expect(await returned.findByText("Team")).toBeTruthy();
  });

  it("keeps Invitations visible for a SingleOrigin Space that receives invitations", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    mockHostApi({
      account,
      auth: {
        uxMode: "single",
        addressMode: "single_origin",
        deploymentMode: "standalone",
        consoleCapabilities: consoleCapabilitiesOf({
          invitations: { received: true, can_join_by_link: false, pending_count: 0 },
        }),
      },
      invitations: {
        quota: 0,
        received: [],
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Received invitations" })).toBeTruthy(),
    );
    // The old condition needed a pending count; the received capability alone
    // keeps the section reachable.
    expect(view.getByRole("link", { name: /^Invitations/ })).toBeTruthy();
    await waitFor(() => expect(view.getByText(/No invitations yet/)).toBeTruthy());
    expect(view.queryByRole("heading", { name: "Join with an invitation link" })).toBeNull();
  });

  it("hides Invitations when the Deployment offers neither inbox nor link joining", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    mockHostApi({
      account,
      auth: {
        consoleCapabilities: consoleCapabilitiesOf({
          invitations: { received: false, can_join_by_link: false, pending_count: 0 },
        }),
      },
      invitations: { quota: 0 },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Create your Space" })).toBeTruthy(),
    );
    expect(view.queryByRole("link", { name: /^Invitations/ })).toBeNull();
    expect(view.queryByRole("button", { name: "Join with a link" })).toBeNull();
  });

  it("joins by a pasted link from Invitations", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    mockHostApi({
      account,
      auth: {
        consoleCapabilities: consoleCapabilitiesOf({
          invitations: { received: false, can_join_by_link: true, pending_count: 0 },
        }),
      },
      invitations: { quota: 1 },
    });
    const view = render(() => <ConsoleApp />);

    const field = await waitFor(() => {
      const input = view.baseElement.querySelector<HTMLInputElement>(
        'section[aria-labelledby="console-invitation-link-title"] input',
      );
      expect(input).toBeTruthy();
      return input as HTMLInputElement;
    });
    flush(() =>
      fireEvent.input(field, {
        target: { value: "http://localhost:3000/space-invite#space-token" },
      }),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Join"), "the Join button is missing"),
      ),
    );

    expect(window.location.pathname).toBe("/space-invite");
    expect(window.location.hash).toBe("#space-token");
  });

  it("does not send an email-less external Account from Invitations into the Account & security dead-end", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    mockHostApi({
      account: consoleAccountOf({ email: "", email_verified: false }),
      auth: {
        emailVerification: true,
        externalProviders: [{ id: "github", kind: "github", display_name: "GitHub" }],
        consoleCapabilities: consoleCapabilitiesOf({
          invitations: { received: true, can_join_by_link: false, pending_count: 0 },
        }),
      },
      invitations: {
        quota: 0,
        receivedStatus: 403,
        receivedCode: "email_unverified",
      },
    });
    const view = render(() => <ConsoleApp />);

    const alert = await view.findByRole("alert");
    expect(alert.textContent).toContain("This Account has no email address");
    expect(alert.textContent).not.toContain("Use an invitation link below");
    expect(alert.querySelector("a")).toBeNull();
  });
});
