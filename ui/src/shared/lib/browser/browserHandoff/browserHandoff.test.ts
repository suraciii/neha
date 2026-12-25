import { afterEach, describe, expect, it, vi } from "vitest";
import { browserLocation } from "@/shared/lib/navigation";
import {
  clearHandoffFragment,
  handoffCodeIn,
  redeemBrowserHandoff,
  reloadAfterBrowserHandoff,
} from "./browserHandoff";

afterEach(() => {
  vi.restoreAllMocks();
  history.replaceState(null, "", "/");
});

describe("browserHandoff", () => {
  it("reads only a browser-handoff fragment", () => {
    expect(handoffCodeIn("#browser-handoff=abc_DEF-123")).toBe("abc_DEF-123");
    expect(handoffCodeIn("#connect-phone")).toBeNull();
    expect(handoffCodeIn("#add-computer")).toBeNull();
    expect(handoffCodeIn("#")).toBeNull();
    expect(handoffCodeIn("#browser-handoff=")).toBeNull();
  });

  it("clears the fragment while keeping the path and search", () => {
    history.replaceState(null, "", "/chats?tab=boards#browser-handoff=code-1");
    clearHandoffFragment();
    expect(location.pathname).toBe("/chats");
    expect(location.search).toBe("?tab=boards");
    expect(location.hash).toBe("");
  });

  it("redeems the code once with a same-origin POST and clears it first", async () => {
    history.replaceState(null, "", "/#browser-handoff=code-1");
    let seenHash = "";
    const fetcher = vi.fn(async (_url: string | URL | Request, init?: RequestInit) => {
      seenHash = location.hash;
      expect(init?.method).toBe("POST");
      expect(init?.credentials).toBe("same-origin");
      expect(init?.body).toBe(JSON.stringify({ code: "code-1" }));
      return new Response("{}", { status: 200 });
    }) as unknown as typeof fetch;

    await expect(redeemBrowserHandoff(fetcher)).resolves.toBe(true);
    expect(fetcher).toHaveBeenCalledWith(
      "/api/host/session/browser-handoff/redeem",
      expect.objectContaining({ method: "POST" }),
    );
    expect(seenHash).toBe("");
    expect(location.hash).toBe("");
  });

  it("does nothing without a handoff and clears the fragment on refusal", async () => {
    const idle = vi.fn() as unknown as typeof fetch;
    await expect(redeemBrowserHandoff(idle)).resolves.toBe(false);
    expect(idle).not.toHaveBeenCalled();

    history.replaceState(null, "", "/#browser-handoff=code-2");
    const refused = vi.fn(
      async () => new Response(JSON.stringify({ code: "unauthorized" }), { status: 401 }),
    ) as unknown as typeof fetch;
    await expect(redeemBrowserHandoff(refused)).resolves.toBe(false);
    expect(location.hash).toBe("");
  });

  it("clears the fragment when the request throws", async () => {
    history.replaceState(null, "", "/#browser-handoff=code-3");
    const failing = vi.fn(async () => {
      throw new Error("offline");
    }) as unknown as typeof fetch;
    await expect(redeemBrowserHandoff(failing)).resolves.toBe(false);
    expect(location.hash).toBe("");
  });

  it("loads the signed-in page again after a redeemed handoff", async () => {
    history.replaceState(null, "", "/chats?tab=boards");
    const replace = vi.spyOn(browserLocation, "replace").mockImplementation(() => {});

    await expect(reloadAfterBrowserHandoff(false)).resolves.toBe(false);
    expect(replace).not.toHaveBeenCalled();

    await expect(reloadAfterBrowserHandoff(true)).resolves.toBe(true);
    expect(replace).toHaveBeenCalledWith("/chats?tab=boards");
  });
});
