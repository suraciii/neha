import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { browserLocation } from "@/shared/lib/navigation";
import { HostError } from "../model/hostApi";
import type {
  ConsoleCapabilities,
  ConsoleInvitationsCapability,
  ReceivedSpaceInvitation,
} from "../model/hostTypes";
import InvitationsView from "./InvitationsView";

function capabilities(
  invitations: Partial<ConsoleInvitationsCapability> = {},
): ConsoleCapabilities {
  return {
    default_section: "invitations",
    spaces: { visible: true, can_create: false },
    invitations: {
      received: true,
      can_join_by_link: false,
      pending_count: 1,
      ...invitations,
    },
    account: {
      credentials: true,
      email: true,
      external_identities: false,
      sessions: true,
      devices: true,
    },
  };
}

function invitation(overrides: Partial<ReceivedSpaceInvitation> = {}): ReceivedSpaceInvitation {
  return {
    id: "inv-1",
    space_id: "space-work",
    space_name: "Work",
    space_address: "work",
    inviter: "Ada",
    role: "member",
    created_at: 1_700_000_000_000_000,
    expires_at: 1_700_000_900_000_000,
    ...overrides,
  };
}

function jsonAnswer(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function renderView(
  options: {
    invitations?: Partial<ConsoleInvitationsCapability>;
    emailDelivery?: boolean;
    hasExternalProviders?: boolean;
    hasEmail?: boolean;
    onJoin?: (url: string) => void;
    onOpenAccount?: () => void;
    onPendingCount?: (count: number, accountId?: string) => void;
    onReload?: (reload: (() => Promise<void>) | null) => void;
    accountId?: string | null;
  } = {},
) {
  return render(() => (
    <InvitationsView
      capabilities={capabilities(options.invitations)}
      rootOrigin={window.location.origin}
      emailDelivery={options.emailDelivery}
      hasExternalProviders={options.hasExternalProviders}
      hasEmail={options.hasEmail}
      accountId={options.accountId}
      onJoin={options.onJoin ?? (() => {})}
      onOpenAccount={options.onOpenAccount}
      onPendingCount={options.onPendingCount}
      onReload={options.onReload}
    />
  ));
}

type Route = (method: string, path: string, init?: RequestInit) => Response | Promise<Response>;

function mockApi(route: Route) {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    return await route(init?.method ?? "GET", String(input), init);
  });
}

async function settleAsync(): Promise<void> {
  await new Promise((done) => setTimeout(done, 0));
  flush();
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  history.replaceState(null, "", "/");
});

describe("InvitationsView received inbox", () => {
  it("shows the loading state while the inbox is read", async () => {
    let release!: (response: Response) => void;
    const gate = new Promise<Response>((resolve) => {
      release = resolve;
    });
    const fetchSpy = mockApi(() => gate);
    const view = renderView({ invitations: { pending_count: 1 } });

    await waitFor(() => expect(fetchSpy).toHaveBeenCalled());
    expect(view.getByText("Loading invitations…")).toBeTruthy();
    expect(view.queryByText(/No invitations yet/)).toBeNull();

    release(jsonAnswer({ invitations: [] }));
    await waitFor(() => expect(view.getByText(/No invitations yet/)).toBeTruthy());
    expect(view.queryByText("Loading invitations…")).toBeNull();
  });

  it("lists the Space, inviter, role, and expiry of every received invitation", async () => {
    const onPendingCount = vi.fn();
    mockApi(() => jsonAnswer({ invitations: [invitation()] }));
    const view = renderView({ onPendingCount });

    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());
    expect(view.baseElement.textContent).toContain("From Ada · Member · Expires");
    expect(view.getByRole("button", { name: "Accept" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Decline" })).toBeTruthy();
    const row = view.baseElement.querySelector<HTMLElement>("li.host__invitation");
    if (!row) throw new Error("the received invitation card is missing");
    expect([...row.querySelectorAll("button")].map((button) => button.textContent?.trim())).toEqual(
      ["Decline", "Accept"],
    );
    await waitFor(() => expect(onPendingCount).toHaveBeenLastCalledWith(1));
  });

  it("accepts an invitation, removes its row, and follows the answer's URL", async () => {
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const onPendingCount = vi.fn();
    const fetchSpy = mockApi((method, path) => {
      if (method === "GET" && path === "/api/host/space-invitations/received") {
        return jsonAnswer({ invitations: [invitation()] });
      }
      if (method === "POST" && path === "/api/host/space-invitations/received/inv-1/accept") {
        return jsonAnswer({
          space: { id: "space-work", address: "work", name: "Work", role: "member" },
          url: "https://work.example.test/__auth?code=handoff-code",
        });
      }
      throw new Error(`unexpected ${method} ${path}`);
    });
    const view = renderView({ onPendingCount });
    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Accept" })));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("https://work.example.test/__auth?code=handoff-code"),
    );
    await waitFor(() => expect(view.queryByText("Work")).toBeNull());
    expect(view.getByText(/No invitations yet/)).toBeTruthy();
    expect(onPendingCount).toHaveBeenLastCalledWith(0);
    expect(
      fetchSpy.mock.calls.some(
        ([url, init]) =>
          String(url) === "/api/host/space-invitations/received/inv-1/accept" &&
          init?.method === "POST",
      ),
    ).toBe(true);
  });

  it("declines an invitation without leaving the page", async () => {
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const onPendingCount = vi.fn();
    mockApi((method, path) => {
      if (method === "GET" && path === "/api/host/space-invitations/received") {
        return jsonAnswer({ invitations: [invitation()] });
      }
      if (method === "POST" && path === "/api/host/space-invitations/received/inv-1/decline") {
        return new Response(null, { status: 204 });
      }
      throw new Error(`unexpected ${method} ${path}`);
    });
    const view = renderView({ onPendingCount });
    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Decline" })));

    await waitFor(() => expect(view.queryByText("Work")).toBeNull());
    expect(view.getByText(/No invitations yet/)).toBeTruthy();
    expect(onPendingCount).toHaveBeenLastCalledWith(0);
    expect(assign).not.toHaveBeenCalled();
  });

  it("asks for another display name after 409 name_taken and retries with it", async () => {
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const onPendingCount = vi.fn();
    let attempts = 0;
    const acceptBodies: unknown[] = [];
    mockApi((method, path, init) => {
      if (method === "GET" && path === "/api/host/space-invitations/received") {
        return jsonAnswer({ invitations: [invitation()] });
      }
      if (method === "POST" && path === "/api/host/space-invitations/received/inv-1/accept") {
        attempts += 1;
        acceptBodies.push(init?.body === undefined ? undefined : JSON.parse(String(init.body)));
        if (attempts === 1) {
          return jsonAnswer(
            { code: "name_taken", message: "that display name is already used in this Space" },
            409,
          );
        }
        return jsonAnswer({
          space: { id: "space-work", address: "work", name: "Work", role: "member" },
          url: "https://work.example.test/__auth?code=handoff-code",
        });
      }
      throw new Error(`unexpected ${method} ${path}`);
    });
    const view = renderView({ onPendingCount });
    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Accept" })));

    const nameInput = await waitFor(() => view.getByLabelText("Display name in this Space"));
    expect(view.getByText("Choose another display name")).toBeTruthy();
    expect(view.getByText(/already has a Member with that display name/)).toBeTruthy();
    expect(view.queryByRole("button", { name: "Accept" })).toBeNull();
    expect(assign).not.toHaveBeenCalled();
    expect(acceptBodies[0]).toBeUndefined();

    flush(() => fireEvent.input(nameInput, { target: { value: "Ada H" } }));
    flush(() => fireEvent.submit(nameInput.closest("form") as HTMLFormElement));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("https://work.example.test/__auth?code=handoff-code"),
    );
    await waitFor(() => expect(view.queryByText("Work")).toBeNull());
    expect(view.getByText(/No invitations yet/)).toBeTruthy();
    expect(onPendingCount).toHaveBeenLastCalledWith(0);
    expect(attempts).toBe(2);
    expect(acceptBodies[1]).toEqual({ display_name: "Ada H" });
  });

  it("cancels the display-name retry and keeps the invitation pending", async () => {
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    mockApi((method, path) => {
      if (method === "GET" && path === "/api/host/space-invitations/received") {
        return jsonAnswer({ invitations: [invitation()] });
      }
      if (method === "POST" && path.endsWith("/accept")) {
        return jsonAnswer({ code: "name_taken", message: "name taken" }, 409);
      }
      throw new Error(`unexpected ${method} ${path}`);
    });
    const view = renderView();
    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Accept" })));
    await waitFor(() => expect(view.getByLabelText("Display name in this Space")).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Cancel" })));

    await waitFor(() => expect(view.queryByLabelText("Display name in this Space")).toBeNull());
    expect(view.getByRole("button", { name: "Accept" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Decline" })).toBeTruthy();
    expect(view.getByText("Work")).toBeTruthy();
    expect(assign).not.toHaveBeenCalled();
  });

  it("explains a blank replacement name and marks the input invalid", async () => {
    const acceptBodies: unknown[] = [];
    mockApi((method, path, init) => {
      if (method === "GET" && path === "/api/host/space-invitations/received") {
        return jsonAnswer({ invitations: [invitation()] });
      }
      if (method === "POST" && path.endsWith("/accept")) {
        acceptBodies.push(init?.body === undefined ? undefined : JSON.parse(String(init.body)));
        return jsonAnswer({ code: "name_taken", message: "name taken" }, 409);
      }
      throw new Error(`unexpected ${method} ${path}`);
    });
    const view = renderView();
    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Accept" })));
    const nameInput = await waitFor(
      () => view.getByLabelText("Display name in this Space") as HTMLInputElement,
    );
    expect(nameInput.getAttribute("aria-invalid")).toBeNull();

    flush(() => fireEvent.submit(nameInput.closest("form") as HTMLFormElement));

    const alert = await waitFor(() => view.getByRole("alert"));
    expect(alert.textContent).toBe("Use a display name of 1 to 64 characters.");
    expect(nameInput.getAttribute("aria-invalid")).toBe("true");
    expect((nameInput.getAttribute("aria-describedby") ?? "").split(/\s+/)).toContain(alert.id);
    await waitFor(() => expect(document.activeElement).toBe(nameInput));
    expect(acceptBodies).toEqual([undefined]);
  });

  it("clears the naming retry when the retry fails for another reason", async () => {
    let attempts = 0;
    mockApi((method, path) => {
      if (method === "GET" && path === "/api/host/space-invitations/received") {
        return jsonAnswer({ invitations: [invitation()] });
      }
      if (method === "POST" && path.endsWith("/accept")) {
        attempts += 1;
        if (attempts === 1) {
          return jsonAnswer({ code: "name_taken", message: "name taken" }, 409);
        }
        return jsonAnswer(
          { code: "invitation_not_pending", message: "the invitation is no longer available" },
          409,
        );
      }
      throw new Error(`unexpected ${method} ${path}`);
    });
    const view = renderView();
    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Accept" })));
    const nameInput = await waitFor(() => view.getByLabelText("Display name in this Space"));
    flush(() => fireEvent.input(nameInput, { target: { value: "Ada H" } }));
    flush(() => fireEvent.submit(nameInput.closest("form") as HTMLFormElement));

    const alert = await waitFor(() => view.getByRole("alert"));
    expect(alert.textContent).toContain(
      messageFor(
        new HostError("the invitation is no longer available", 409, "invitation_not_pending"),
      ),
    );
    await waitFor(() => expect(view.queryByLabelText("Display name in this Space")).toBeNull());
    expect(view.getByRole("button", { name: "Accept" })).toBeTruthy();
    expect(attempts).toBe(2);
  });

  it("resets the naming retry when the inbox reloads", async () => {
    mockApi((method, path) => {
      if (method === "GET" && path === "/api/host/space-invitations/received") {
        return jsonAnswer({ invitations: [invitation()] });
      }
      if (method === "POST" && path.endsWith("/accept")) {
        return jsonAnswer({ code: "name_taken", message: "name taken" }, 409);
      }
      throw new Error(`unexpected ${method} ${path}`);
    });
    let reload: (() => Promise<void>) | null | undefined;
    const view = renderView({
      onReload: (callback) => {
        reload = callback;
      },
    });
    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Accept" })));
    const nameInput = await waitFor(() => view.getByLabelText("Display name in this Space"));
    flush(() => fireEvent.input(nameInput, { target: { value: "Ada H" } }));

    await reload?.();
    await waitFor(() => expect(view.queryByLabelText("Display name in this Space")).toBeNull());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Accept" })));
    const reopened = await waitFor(
      () => view.getByLabelText("Display name in this Space") as HTMLInputElement,
    );
    expect(reopened.value).toBe("");
  });

  it("shows the shared refusal copy when accepting fails and keeps the row", async () => {
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    mockApi((method, path) => {
      if (method === "GET" && path === "/api/host/space-invitations/received") {
        return jsonAnswer({ invitations: [invitation()] });
      }
      if (method === "POST" && path.endsWith("/accept")) {
        return jsonAnswer(
          { code: "invitation_not_pending", message: "the invitation is no longer available" },
          409,
        );
      }
      throw new Error(`unexpected ${method} ${path}`);
    });
    const view = renderView();
    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Accept" })));

    const alert = await waitFor(() => {
      const element = view.baseElement.querySelector(".host__error[role='alert']");
      expect(element).toBeTruthy();
      return element as HTMLElement;
    });
    expect(alert.textContent).toContain(
      messageFor(
        new HostError("the invitation is no longer available", 409, "invitation_not_pending"),
      ),
    );
    expect(alert.textContent).not.toContain("the invitation is no longer available");
    expect(view.getByText("Work")).toBeTruthy();
    expect(assign).not.toHaveBeenCalled();
  });

  it("asks for email verification instead of showing an empty inbox", async () => {
    mockApi(() =>
      jsonAnswer(
        { code: "email_unverified", message: "verify your email before reading invitations" },
        403,
      ),
    );
    const view = renderView({ invitations: { pending_count: 0 }, emailDelivery: true });

    const prompt = await waitFor(() => {
      const text = view.baseElement.querySelector(".host__unverified");
      expect(text).toBeTruthy();
      return text as HTMLElement;
    });
    expect(prompt.textContent).toContain(
      "Verify your email address before accepting Space invitations.",
    );
    const link = view.getByRole("link", { name: "Verify email in Account & security" });
    expect(link.getAttribute("href")).toBe("/console/account");
    expect(view.queryByText(/No invitations yet/)).toBeNull();
  });

  it("opens Account & security in the Console instead of loading a new page", async () => {
    mockApi(() =>
      jsonAnswer(
        { code: "email_unverified", message: "verify your email before reading invitations" },
        403,
      ),
    );
    const onOpenAccount = vi.fn();
    const view = renderView({
      invitations: { pending_count: 0 },
      emailDelivery: true,
      onOpenAccount,
    });

    const link = await waitFor(() =>
      view.getByRole("link", { name: "Verify email in Account & security" }),
    );
    const dispatched = fireEvent.click(link);

    expect(onOpenAccount).toHaveBeenCalledTimes(1);
    expect(dispatched).toBe(false);
  });

  it("guides to external sign-in linking when mail delivery is off and providers exist", async () => {
    mockApi(() =>
      jsonAnswer(
        { code: "email_unverified", message: "verify your email before reading invitations" },
        403,
      ),
    );
    const onOpenAccount = vi.fn();
    const view = renderView({
      invitations: { pending_count: 0 },
      emailDelivery: false,
      hasExternalProviders: true,
      onOpenAccount,
    });

    const prompt = await view.findByRole("alert");
    expect(prompt.textContent).toContain("Link an external sign-in that uses the same email");
    const link = view.getByRole("link", { name: "Open Account & security" });
    expect(link.getAttribute("href")).toBe("/console/account");
    fireEvent.click(link);
    expect(onOpenAccount).toHaveBeenCalledTimes(1);
  });

  it("omits the Account & security dead-end link when neither mail delivery nor external providers exist", async () => {
    mockApi(() =>
      jsonAnswer(
        { code: "email_unverified", message: "verify your email before reading invitations" },
        403,
      ),
    );
    const view = renderView({
      invitations: { pending_count: 0 },
      emailDelivery: false,
      hasExternalProviders: false,
    });

    const prompt = await view.findByRole("alert");
    expect(prompt.textContent).toContain("This deployment cannot verify email addresses");
    expect(prompt.textContent).not.toContain("Use an invitation link below");
    expect(view.queryByRole("link", { name: /Account & security/ })).toBeNull();
  });

  it("mentions the link form below only when can_join_by_link is true", async () => {
    mockApi(() =>
      jsonAnswer(
        { code: "email_unverified", message: "verify your email before reading invitations" },
        403,
      ),
    );
    const view = renderView({
      invitations: { pending_count: 0, can_join_by_link: true },
      emailDelivery: false,
      hasExternalProviders: false,
    });

    const prompt = await view.findByRole("alert");
    expect(prompt.textContent).toContain("Use an invitation link below");
  });

  it("omits the Account & security dead-end for email-less Accounts and respects can_join_by_link", async () => {
    mockApi(() =>
      jsonAnswer(
        { code: "email_unverified", message: "verify your email before reading invitations" },
        403,
      ),
    );
    const noLink = renderView({
      invitations: { pending_count: 0, can_join_by_link: false },
      emailDelivery: true,
      hasExternalProviders: true,
      hasEmail: false,
    });
    const noLinkPrompt = await noLink.findByRole("alert");
    expect(noLinkPrompt.textContent).toContain("This Account has no email address");
    expect(noLinkPrompt.textContent).not.toContain("Use an invitation link below");
    expect(noLink.queryByRole("link", { name: /Account & security/ })).toBeNull();
    cleanup();

    const withLink = renderView({
      invitations: { pending_count: 0, can_join_by_link: true },
      emailDelivery: true,
      hasExternalProviders: true,
      hasEmail: false,
    });
    const withLinkPrompt = await withLink.findByRole("alert");
    expect(withLinkPrompt.textContent).toContain("This Account has no email address");
    expect(withLinkPrompt.textContent).toContain("Use an invitation link below");
    expect(withLink.queryByRole("link", { name: /Account & security/ })).toBeNull();
  });

  it("shows the server message on a failed read and retries the inbox", async () => {
    let reads = 0;
    mockApi(() => {
      reads += 1;
      if (reads === 1) {
        return jsonAnswer(
          { code: "refused", message: "the invitation list is not available" },
          400,
        );
      }
      return jsonAnswer({ invitations: [invitation()] });
    });
    const view = renderView();

    const alert = await waitFor(() => {
      const element = view.baseElement.querySelector(".host__error[role='alert']");
      expect(element).toBeTruthy();
      return element as HTMLElement;
    });
    expect(alert.textContent).toContain("the invitation list is not available");
    expect(view.queryByText(/No invitations yet/)).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());
    expect(view.queryByRole("alert")).toBeNull();
  });

  it("keeps the link form beside the inbox when the Deployment offers both", async () => {
    mockApi(() => jsonAnswer({ invitations: [] }));
    const onJoin = vi.fn();
    const view = renderView({
      invitations: { received: true, can_join_by_link: true, pending_count: 0 },
      onJoin,
    });

    await waitFor(() => expect(view.getByText(/No invitations yet/)).toBeTruthy());
    expect(view.getByRole("heading", { name: "Received invitations" })).toBeTruthy();
    expect(view.getByRole("heading", { name: "Join with an invitation link" })).toBeTruthy();

    const field = view.baseElement.querySelector<HTMLInputElement>(
      'section[aria-labelledby="console-invitation-link-title"] input',
    );
    if (!field) throw new Error("the invitation link field is missing");
    flush(() =>
      fireEvent.input(field, {
        target: { value: `${window.location.origin}/space-invite#space-token` },
      }),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Join" })));
    expect(onJoin).toHaveBeenCalledWith(`${window.location.origin}/space-invite#space-token`);
  });

  it("offers only the link form when the Deployment has no received inbox", async () => {
    const fetchSpy = mockApi(() => jsonAnswer({ invitations: [] }));
    const view = renderView({
      invitations: { received: false, can_join_by_link: true, pending_count: 0 },
    });

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Join with an invitation link" })).toBeTruthy(),
    );
    expect(view.queryByRole("heading", { name: "Received invitations" })).toBeNull();
    expect(view.queryByText(/No invitations yet/)).toBeNull();
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  it("keeps the link form on one row and describes its field with the error", async () => {
    mockApi(() => jsonAnswer({ invitations: [] }));
    const view = renderView({
      invitations: { received: true, can_join_by_link: true, pending_count: 0 },
    });
    await waitFor(() => expect(view.getByText(/No invitations yet/)).toBeTruthy());

    const form = view.baseElement.querySelector<HTMLFormElement>("form.host__join-form");
    if (!form) throw new Error("the join form is missing");
    const field = form.querySelector<HTMLInputElement>("input");
    if (!field) throw new Error("the invitation link field is missing");
    expect(field.getAttribute("aria-describedby")).toBeNull();

    flush(() => fireEvent.input(field, { target: { value: "not a link" } }));
    flush(() => fireEvent.submit(form));

    const alert = await waitFor(() => {
      const element = form.querySelector<HTMLElement>('[role="alert"]');
      expect(element).toBeTruthy();
      return element as HTMLElement;
    });
    expect(field.getAttribute("aria-describedby")).toBe(alert.id);
    expect(field.getAttribute("aria-invalid")).toBe("true");
  });

  it("reloads the inbox when the Console reports a verified email", async () => {
    let reads = 0;
    mockApi((method, path) => {
      if (method === "GET" && path === "/api/host/space-invitations/received") {
        reads += 1;
        return jsonAnswer({ invitations: reads === 1 ? [] : [invitation()] });
      }
      throw new Error(`unexpected ${method} ${path}`);
    });
    let reload: (() => Promise<void>) | null | undefined;
    const view = renderView({
      onReload: (callback) => {
        reload = callback;
      },
    });

    await waitFor(() => expect(view.getByText(/No invitations yet/)).toBeTruthy());
    expect(reload).toBeTruthy();
    await reload?.();
    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());
    expect(reads).toBe(2);
  });

  it("reports the pending count with the Account that owns the inbox", async () => {
    mockApi(() => jsonAnswer({ invitations: [invitation()] }));
    const onPendingCount = vi.fn();
    renderView({ accountId: "member-1", onPendingCount });

    await waitFor(() => expect(onPendingCount).toHaveBeenLastCalledWith(1, "member-1"));
  });

  it("unregisters the inbox reload and ignores a late read after unmount", async () => {
    let release!: (response: Response) => void;
    const gate = new Promise<Response>((resolve) => {
      release = resolve;
    });
    const fetchSpy = mockApi(() => gate);
    const onPendingCount = vi.fn();
    const reloads: Array<(() => Promise<void>) | null> = [];
    const view = renderView({
      accountId: "member-1",
      onPendingCount,
      onReload: (reload) => reloads.push(reload),
    });

    await waitFor(() => expect(fetchSpy).toHaveBeenCalledTimes(1));
    expect(typeof reloads[0]).toBe("function");
    const reload = reloads[0] ?? null;

    view.unmount();
    expect(reloads.at(-1)).toBeNull();

    release(jsonAnswer({ invitations: [invitation()] }));
    await settleAsync();
    await reload?.();
    expect(onPendingCount).not.toHaveBeenCalled();
    expect(fetchSpy).toHaveBeenCalledTimes(1);
  });

  it("ignores an in-flight accept after unmount", async () => {
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    let releaseAccept!: (response: Response) => void;
    const acceptGate = new Promise<Response>((resolve) => {
      releaseAccept = resolve;
    });
    const fetchSpy = mockApi((method, path) => {
      if (method === "GET" && path === "/api/host/space-invitations/received") {
        return jsonAnswer({ invitations: [invitation()] });
      }
      if (method === "POST" && path === "/api/host/space-invitations/received/inv-1/accept") {
        return acceptGate;
      }
      throw new Error(`unexpected ${method} ${path}`);
    });
    const onPendingCount = vi.fn();
    const view = renderView({ accountId: "member-1", onPendingCount });
    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Accept" })));
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(([url]) =>
          String(url).endsWith("/api/host/space-invitations/received/inv-1/accept"),
        ),
      ).toBe(true),
    );
    view.unmount();

    releaseAccept(
      jsonAnswer({
        space: { id: "space-work", address: "work", name: "Work", role: "member" },
        url: "https://work.example.test/__auth?code=handoff-code",
      }),
    );
    await settleAsync();

    expect(onPendingCount).toHaveBeenCalledTimes(1);
    expect(onPendingCount).toHaveBeenLastCalledWith(1, "member-1");
    expect(assign).not.toHaveBeenCalled();
  });

  it("keeps the newest inbox read when an earlier load answers late", async () => {
    let releaseFirst!: (response: Response) => void;
    const first = new Promise<Response>((resolve) => {
      releaseFirst = resolve;
    });
    let reads = 0;
    mockApi((method, path) => {
      if (method === "GET" && path === "/api/host/space-invitations/received") {
        reads += 1;
        return reads === 1
          ? first
          : jsonAnswer({ invitations: [invitation({ id: "inv-2", space_name: "Home" })] });
      }
      throw new Error(`unexpected ${method} ${path}`);
    });
    const onPendingCount = vi.fn();
    let reload: (() => Promise<void>) | null | undefined;
    const view = renderView({
      accountId: "member-1",
      onPendingCount,
      onReload: (callback) => {
        reload = callback;
      },
    });

    await waitFor(() => expect(reads).toBe(1));
    await reload?.();
    await waitFor(() => expect(view.getByText("Home")).toBeTruthy());
    expect(onPendingCount).toHaveBeenLastCalledWith(1, "member-1");

    releaseFirst(
      jsonAnswer({
        invitations: [invitation(), invitation({ id: "inv-2", space_name: "Home" })],
      }),
    );
    await settleAsync();

    expect(view.getByText("Home")).toBeTruthy();
    expect(view.queryByText("Work")).toBeNull();
    expect(onPendingCount).toHaveBeenCalledTimes(1);
    expect(onPendingCount).toHaveBeenLastCalledWith(1, "member-1");
  });
});
