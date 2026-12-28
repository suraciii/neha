// The one HTTP transport every `/api` call crosses: a 204 or an empty answer is
// no content, a refusal keeps its status, code and (when it has one) body.
import { afterEach, describe, expect, it, vi } from "vitest";

import { ApiError, api, apiRequest, apiRequestVoid } from "./client";

function refusal(body: unknown, status: number): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

afterEach(() => vi.restoreAllMocks());

describe("the API transport", () => {
  it("treats 204 and an empty 200 as no content", async () => {
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(new Response(null, { status: 204 }))
      .mockResolvedValueOnce(new Response("", { status: 200 }))
      .mockResolvedValueOnce(new Response(null, { status: 204 }));

    await expect(apiRequest("/api/space/leave", { method: "POST" })).resolves.toBeNull();
    await expect(apiRequest("/api/space/invitations")).resolves.toBeNull();
    await expect(
      apiRequestVoid("/api/space/members/u2/remove", { method: "POST" }),
    ).resolves.toBeUndefined();
  });

  it("keeps a refusal's status, code, and body", async () => {
    const body = { code: "cleanup_pending", message: "the Space is still cleaning up" };
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(refusal(body, 503));

    const refused = apiRequest("/api/space/leave", { method: "POST" });
    await expect(refused).rejects.toBeInstanceOf(ApiError);
    await expect(refused).rejects.toMatchObject({
      status: 503,
      code: "cleanup_pending",
      message: "the Space is still cleaning up",
      body,
    });
  });

  it("sends the page origin so a same-origin mutation is accepted", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(new Response(null, { status: 204 }));

    await apiRequestVoid("/api/logout/space", { method: "POST" });

    const init = fetchSpy.mock.calls[0]?.[1];
    expect(init?.method).toBe("POST");
    expect(init?.credentials).toBe("include");
    expect(new Headers(init?.headers).get("Origin")).toBe(window.location.origin);
  });

  it("sends a link's one-time value in the finish request body", async () => {
    const token = "a".repeat(43);
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      new Response(JSON.stringify({ provider_id: "google", verified_email: false }), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    );

    await expect(api.completeIdentityLink(token)).resolves.toEqual({
      provider_id: "google",
      verified_email: false,
    });

    const [url, init] = fetchSpy.mock.calls[0] ?? [];
    expect(url).toBe("/api/host/identities/link/complete");
    expect(init?.method).toBe("POST");
    expect(init?.body).toBe(JSON.stringify({ token }));
  });

  it("sends an invitation create landing and reads live status and URL", async () => {
    const invitationId = "0190a5b0-0000-7000-8000-000000000010";
    const boardId = "0190a5b0-0000-7000-8000-000000000012";
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ url: "https://neha.test/space-invite#x", invitation: {} }), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ id: invitationId, status: "pending" }), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ url: "https://neha.test/space-invite#fresh" }), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
      );

    await api.createSpaceInvitation("Launch Board", "req-1", 1, undefined, {
      kind: "board",
      id: boardId,
    });
    expect(fetchSpy.mock.calls[0]?.[0]).toBe("/api/space/invitations");
    expect(fetchSpy.mock.calls[0]?.[1]?.method).toBe("POST");
    expect(fetchSpy.mock.calls[0]?.[1]?.body).toBe(
      JSON.stringify({
        label: "Launch Board",
        request_id: "req-1",
        max_uses: 1,
        landing_kind: "board",
        landing_id: boardId,
      }),
    );

    await expect(api.spaceInvitationStatus(invitationId)).resolves.toMatchObject({
      id: invitationId,
      status: "pending",
    });
    expect(fetchSpy.mock.calls[1]?.[0]).toBe(`/api/space/invitations/${invitationId}`);
    expect(fetchSpy.mock.calls[1]?.[1]?.method).toBeUndefined();

    await expect(api.spaceInvitationUrl(invitationId)).resolves.toEqual({
      url: "https://neha.test/space-invite#fresh",
    });
    expect(fetchSpy.mock.calls[2]?.[0]).toBe(`/api/space/invitations/${invitationId}/url`);
  });

  it("omits a blank invitation note instead of sending an empty label", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ url: "https://neha.test/space-invite#x", invitation: {} }), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ url: null, invitation: {} }), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
      );

    await api.createSpaceInvitation("", "req-empty", 1);
    await api.createSpaceInvitation("   ", "req-direct", undefined, "grace@example.com");

    expect(fetchSpy.mock.calls.map((call) => call[1]?.body)).toEqual([
      JSON.stringify({ request_id: "req-empty", max_uses: 1 }),
      JSON.stringify({ request_id: "req-direct", recipient: "grace@example.com" }),
    ]);
  });

  it("posts an empty JSON body when signing out of a Space", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      new Response(JSON.stringify({ signed_out: true }), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    );

    await api.logoutSpace();

    const [url, init] = fetchSpy.mock.calls[0] ?? [];
    expect(url).toBe("/api/logout/space");
    expect(init?.method).toBe("POST");
    expect(new Headers(init?.headers).get("content-type")).toBe("application/json");
    expect(init?.body).toBe("{}");
  });

  it("sends an invitation in the start request body and never in its URL", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      new Response(JSON.stringify({ url: "https://accounts.google.test/o/oauth2/auth" }), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    );

    await expect(
      api.startExternalSignIn({
        providerId: "google",
        returnTo: "/login?space=s1",
        invite: "invitation-secret",
      }),
    ).resolves.toEqual({ url: "https://accounts.google.test/o/oauth2/auth" });

    const [url, init] = fetchSpy.mock.calls[0] ?? [];
    expect(url).toBe("/api/host/oauth/google/start");
    expect(init?.method).toBe("POST");
    expect(init?.body).toBe(
      JSON.stringify({ return_to: "/login?space=s1", invite: "invitation-secret" }),
    );
  });

  it("mints a pairing token and reads SSH upgrade jobs over the Space API", async () => {
    const answer = (body: unknown) =>
      new Response(JSON.stringify(body), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer({ token: "t".repeat(43), expires_in: 600 }))
      .mockResolvedValueOnce(answer({ job: "job-1" }))
      .mockResolvedValueOnce(answer({ state: "running", step: "download", completed: ["probe"] }));

    await expect(api.createComputerPairToken()).resolves.toEqual({
      token: "t".repeat(43),
      expires_in: 600,
    });
    expect(fetchSpy.mock.calls[0]?.[0]).toBe("/api/computers/pair-token");
    expect(fetchSpy.mock.calls[0]?.[1]?.method).toBe("POST");
    expect(fetchSpy.mock.calls[0]?.[1]?.body).toBe("{}");

    await expect(
      api.startSshUpgrade("s1", {
        confirm: true,
        release_base: "https://mirror.example.com/neha",
      }),
    ).resolves.toEqual({ job: "job-1" });
    expect(fetchSpy.mock.calls[1]?.[0]).toBe("/api/computers/s1/ssh-upgrade");
    expect(fetchSpy.mock.calls[1]?.[1]?.method).toBe("POST");
    expect(fetchSpy.mock.calls[1]?.[1]?.body).toBe(
      JSON.stringify({ confirm: true, release_base: "https://mirror.example.com/neha" }),
    );

    await expect(api.sshUpgradeJob("s1", "job-1")).resolves.toEqual({
      state: "running",
      step: "download",
      completed: ["probe"],
    });
    expect(fetchSpy.mock.calls[2]?.[0]).toBe("/api/computers/s1/ssh-upgrade/job-1");
    expect(fetchSpy.mock.calls[2]?.[1]?.method).toBeUndefined();
  });
});
