import { createRoot } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createOperatorInvitations } from "./operatorInvitations";

function jsonAnswer(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

const disposers: (() => void)[] = [];

function controller(setError: (message: string | null) => void = () => {}) {
  let invitations!: ReturnType<typeof createOperatorInvitations>;
  const dispose = createRoot((end) => {
    invitations = createOperatorInvitations({
      busy: () => false,
      withBusy: async (action) => action(),
      setError,
      setNotice: () => {},
      invitationStatus: () => "pending",
      refs: {},
    });
    return end;
  });
  disposers.push(dispose);
  return invitations;
}

afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  vi.restoreAllMocks();
});

describe("operator invitation loads", () => {
  it("drops an Invitations response and failure that arrive after sign-out", async () => {
    let releaseSuccess!: (response: Response) => void;
    let releaseFailure!: (response: Response) => void;
    const successGate = new Promise<Response>((resolve) => {
      releaseSuccess = resolve;
    });
    const failureGate = new Promise<Response>((resolve) => {
      releaseFailure = resolve;
    });
    vi.spyOn(globalThis, "fetch")
      .mockImplementationOnce(() => successGate)
      .mockImplementationOnce(() => failureGate);
    const errors: (string | null)[] = [];
    const invitations = controller((message) => errors.push(message));

    const success = invitations.loadInvitations();
    invitations.resetInvitations();
    releaseSuccess(jsonAnswer({ invitations: [{ id: "inv-1" }] }));
    await expect(success).resolves.toBeUndefined();
    expect(invitations.invitations()).toEqual([]);

    const failure = invitations.loadInvitations();
    invitations.resetInvitations();
    releaseFailure(jsonAnswer({ code: "email_unverified", message: "verify first" }, 403));
    await expect(failure).resolves.toBeUndefined();
    expect(errors).toEqual([]);
  });

  it("still rejects a current Invitations failure to its caller", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      jsonAnswer({ code: "email_unverified", message: "verify your email first" }, 403),
    );
    const invitations = controller();

    await expect(invitations.loadInvitations()).rejects.toThrow();
  });
});
